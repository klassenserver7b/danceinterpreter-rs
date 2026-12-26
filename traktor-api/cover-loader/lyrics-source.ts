import {readdir, readFile, stat} from "node:fs/promises";
import {basename, dirname, extname, join} from "node:path";
import {parseDocument} from "yaml";
import {type IAudioMetadata, LyricsContentType, parseWebStream, TimestampFormat} from "music-metadata";

/** USLT description marker for embedded Lyricsfile YAML (REQ-012 / VAL-007). */
export const USLT_LYRICSFILE_MARKER = "LYRICSFILE";

/** VAL-002: minimum number of tagged non-empty lines required to classify text as LRC. */
export const LRC_MIN_TAGGED_LINES = 2;
/** VAL-002: tagged lines must be a strict majority (> threshold) of non-empty lines. */
export const LRC_MAJORITY_THRESHOLD = 0.5;

/** SEC-001 / VAL-005: maximum size of a lyrics sidecar (1 MiB). */
export const MAX_SIDECAR_BYTES = 1024 * 1024;

/** Origin marker carried in the `description` field of lyricsfile-sourced payloads. */
export const LYRICSFILE_DESCRIPTION = "lyricsfile";
/** Origin marker carried in the `description` field of `.lrc` sidecar payloads. */
export const LRC_DESCRIPTION = "lrc";

const MAX_U32 = 0xffff_ffff;

export interface LrcEntry {
    timestampMs: number;
    text: string;
}

export interface WordSpanPayload {
    text: string;
    startMs: number;
    endMs?: number | null;
}

export interface WordSynchronizedLinePayload {
    text: string;
    startMs: number;
    endMs?: number | null;
    words: WordSpanPayload[];
}

export type LyricsPayload =
    | {
    type: "synchronized";
    language: string;
    description: string;
    timestampFormat: number;
    contentType: number;
    content: [number, string][];
}
    | {
    type: "unsynchronized";
    language: string;
    description: string;
    text: string;
}
    | {
    type: "wordSynchronized";
    language: string;
    description: string;
    lines: WordSynchronizedLinePayload[];
};

export interface ParsedLyricsfileWord {
    text: string;
    startMs: number;
    endMs?: number | null;
}

export interface ParsedLyricsfileLine {
    text: string;
    startMs: number;
    endMs?: number | null;
    words: ParsedLyricsfileWord[];
}

export type LyricsfileVariant = "word" | "line" | "plain";

export interface ParsedLyricsfile {
    version: "1.0";
    variant: LyricsfileVariant;
    language: string;
    title?: string;
    artist?: string;
    lines?: ParsedLyricsfileLine[];
    plain?: string;
}

/**
 * REQ-001 (amended) source ranks. Higher wins; within a sync kind sidecars outrank tags.
 * A plain-only sidecar deliberately ranks below every line/word tag source (REQ-001 / AC-019).
 */
export const LYRICS_SOURCE_RANK = {
    wordLyricsfileSidecar: 80,
    wordEmbeddedUsltLyricsfile: 70,
    lineLyricsfileSidecar: 60,
    lrcSidecar: 50,
    sylt: 40,
    usltLrc: 30,
    plainLyricsfileSidecar: 20,
    usltPlain: 10,
} as const;

export interface RankedLyricsCandidate {
    rank: number;
    source: string;
    payload: LyricsPayload;
}

export interface ResolveLyricsOptions {
    /**
     * Pre-read metadata (e.g. from the existing cover-loader `getMetadata` flow).
     * When the property is present (even if `null`), no audio file is parsed again.
     */
    metadata?: IAudioMetadata | null;
    /** Override for tests; defaults to reading the local audio file with `music-metadata`. */
    loadMetadata?: (translatedPath: string) => Promise<IAudioMetadata | null>;
}

function stripBom(text: string): string {
    return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
}

function splitLines(text: string): string[] {
    return stripBom(text).split(/\r\n|\n|\r/);
}

function clampTimestamp(value: number): number {
    const truncated = Math.trunc(value);
    if (truncated <= 0) return 0;
    return Math.min(truncated, MAX_U32);
}

// --- LRC -------------------------------------------------------------------

// [mm:ss], [mm:ss.f], [mm:ss.ff], [mm:ss.fff] with , or . as fraction separator
const LRC_TAG_STICKY = /\[(\d+):([0-5]\d)(?:[.,](\d{1,3}))?\]/y;
const ENHANCED_LRC_TAG = /<\d+:[0-5]\d(?:[.,]\d{1,3})?>/g;

function matchLrcTagAt(line: string, index: number): { timestampMs: number; end: number } | null {
    LRC_TAG_STICKY.lastIndex = index;
    const match = LRC_TAG_STICKY.exec(line);
    if (!match) return null;

    const minutes = Number.parseInt(match[1]!, 10);
    const seconds = Number.parseInt(match[2]!, 10);
    const fraction = match[3] ?? "";
    const fractionMs = fraction.length === 0 ? 0 : Number.parseInt(fraction.padEnd(3, "0"), 10);
    const total = minutes * 60_000 + seconds * 1000 + fractionMs;
    if (!Number.isFinite(total)) return null;

    return {timestampMs: clampTimestamp(total), end: index + match[0].length};
}

function parseLrcLine(rawLine: string): { timestampsMs: number[]; text: string } | null {
    // Tags are the leading part of the line; tolerate leading whitespace.
    const line = rawLine.replace(/^\s+/, "");
    const timestampsMs: number[] = [];
    let cursor = 0;

    while (cursor < line.length) {
        const tag = matchLrcTagAt(line, cursor);
        if (!tag) break;
        timestampsMs.push(tag.timestampMs);
        cursor = tag.end;
    }

    if (timestampsMs.length === 0) return null;

    // Enhanced-LRC inline word tags are stripped, not honoured (v1).
    const text = line.slice(cursor).replace(ENHANCED_LRC_TAG, "");
    return {timestampsMs, text};
}

/**
 * VAL-002 LRC classifier: at least `LRC_MIN_TAGGED_LINES` non-empty lines with a valid
 * leading `[mm:ss(,|.f{1,3})]` tag AND those tagged lines strictly exceed
 * `LRC_MAJORITY_THRESHOLD` of all non-empty lines.
 */
export function detectLrcText(text: string): boolean {
    const lines = splitLines(text);
    let nonEmpty = 0;
    let tagged = 0;

    for (const rawLine of lines) {
        if (rawLine.trim().length === 0) continue;
        nonEmpty++;
        if (parseLrcLine(rawLine) !== null) tagged++;
    }

    if (nonEmpty === 0 || tagged < LRC_MIN_TAGGED_LINES) return false;
    return tagged / nonEmpty > LRC_MAJORITY_THRESHOLD;
}

/**
 * REQ-005 LRC parser. Multi-tag lines produce one entry per tag; metadata and untagged
 * lines are ignored; `[offset:]` is intentionally NOT applied (GUD-003). Entries are
 * returned sorted ascending by timestamp (stable).
 */
export function parseLrc(text: string): LrcEntry[] | null {
    const ordered: Array<{ timestampMs: number; text: string; order: number }> = [];
    let order = 0;

    for (const rawLine of splitLines(text)) {
        const parsed = parseLrcLine(rawLine);
        if (!parsed) continue;
        for (const timestampMs of parsed.timestampsMs) {
            ordered.push({timestampMs, text: parsed.text, order: order++});
        }
    }

    if (ordered.length === 0) return null;

    ordered.sort((a, b) => a.timestampMs - b.timestampMs || a.order - b.order);
    return ordered.map(({timestampMs, text}) => ({timestampMs, text}));
}

// --- Lyricsfile (YAML) -----------------------------------------------------

function parseRequiredTimestamp(value: unknown): number | null {
    if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return null;
    return clampTimestamp(value);
}

function parseOptionalTimestamp(value: unknown): { ok: true; value: number | undefined } | { ok: false } {
    if (value === undefined || value === null) return {ok: true, value: undefined};
    if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return {ok: false};
    return {ok: true, value: clampTimestamp(value)};
}

function parseLyricsfileWord(raw: unknown): ParsedLyricsfileWord | null {
    if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return null;
    const obj = raw as Record<string, unknown>;
    if (typeof obj["text"] !== "string") return null;
    const startMs = parseRequiredTimestamp(obj["start_ms"]);
    if (startMs === null) return null;
    const endMs = parseOptionalTimestamp(obj["end_ms"]);
    if (!endMs.ok) return null;
    return {
        text: obj["text"],
        startMs,
        ...(endMs.value !== undefined ? {endMs: endMs.value} : {}),
    };
}

function parseLyricsfileLine(raw: unknown): ParsedLyricsfileLine | null {
    if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return null;
    const obj = raw as Record<string, unknown>;
    if (typeof obj["text"] !== "string") return null;
    const startMs = parseRequiredTimestamp(obj["start_ms"]);
    if (startMs === null) return null;
    const endMs = parseOptionalTimestamp(obj["end_ms"]);
    if (!endMs.ok) return null;

    const words: ParsedLyricsfileWord[] = [];
    if (obj["words"] !== undefined && obj["words"] !== null) {
        if (!Array.isArray(obj["words"])) return null;
        for (const rawWord of obj["words"]) {
            const word = parseLyricsfileWord(rawWord);
            if (!word) return null;
            words.push(word);
        }
    }

    return {
        text: obj["text"],
        startMs,
        ...(endMs.value !== undefined ? {endMs: endMs.value} : {}),
        words,
    };
}

function sortLinesStable(lines: ParsedLyricsfileLine[]): ParsedLyricsfileLine[] {
    return lines
        .map((line, index) => ({line, index}))
        .sort((a, b) => a.line.startMs - b.line.startMs || a.index - b.index)
        .map(entry => entry.line);
}

/**
 * REQ-004 / SEC-001 Lyricsfile 1.0 parser. Returns `null` for rejected documents
 * (wrong/missing version, duplicate keys, custom tags, multiple YAML documents,
 * oversized input, malformed structure, instrumental or otherwise empty lyrics).
 */
export function parseLyricsfile(yamlText: string): ParsedLyricsfile | null {
    if (typeof yamlText !== "string") return null;

    const clean = stripBom(yamlText);
    if (Buffer.byteLength(clean, "utf8") > MAX_SIDECAR_BYTES) return null;

    let doc: ReturnType<typeof parseDocument>;
    try {
        // yaml's `uniqueKeys` defaults to true; we pass it explicitly to document the
        // duplicate-key rejection required by SEC-001 / VAL-005. `schema: "core"` avoids
        // yaml-1.1 coercions; unresolved (custom) tags surface as warnings and are rejected.
        doc = parseDocument(clean, {
            uniqueKeys: true,
            prettyErrors: false,
            schema: "core",
        });
    } catch {
        return null;
    }

    if (doc.errors.length > 0) return null;
    // Rejects custom/unresolved tags ("Unresolved tag: !foo") and single-document violations.
    if (doc.warnings.length > 0) return null;
    if (!doc.contents) return null;

    let data: unknown;
    try {
        data = doc.toJS();
    } catch {
        return null;
    }

    if (typeof data !== "object" || data === null || Array.isArray(data)) return null;
    const root = data as Record<string, unknown>;

    // REQ-004: version MUST be the exact string "1.0" (unquoted YAML `1.0` parses as number).
    if (root["version"] !== "1.0") return null;

    let metadata: Record<string, unknown> = {};
    const rawMetadata = root["metadata"];
    if (rawMetadata !== undefined && rawMetadata !== null) {
        if (typeof rawMetadata !== "object" || Array.isArray(rawMetadata)) return null;
        metadata = rawMetadata as Record<string, unknown>;
    }

    // REQ-004: instrumental (or no lines and no plain) yields no lyrics.
    if (metadata["instrumental"] === true) return null;

    const language = typeof metadata["language"] === "string" ? metadata["language"] : "";
    const title = typeof metadata["title"] === "string" ? metadata["title"] : undefined;
    const artist = typeof metadata["artist"] === "string" ? metadata["artist"] : undefined;
    const common = {
        version: "1.0" as const,
        language,
        ...(title !== undefined ? {title} : {}),
        ...(artist !== undefined ? {artist} : {}),
    };

    let lines: ParsedLyricsfileLine[] | undefined;
    const rawLines = root["lines"];
    if (rawLines !== undefined && rawLines !== null) {
        if (!Array.isArray(rawLines)) return null;
        if (rawLines.length > 0) {
            const parsedLines: ParsedLyricsfileLine[] = [];
            for (const rawLine of rawLines) {
                const line = parseLyricsfileLine(rawLine);
                if (!line) return null;
                parsedLines.push(line);
            }
            lines = sortLinesStable(parsedLines);
        }
    }

    let plain: string | undefined;
    const rawPlain = root["plain"];
    if (rawPlain !== undefined && rawPlain !== null) {
        if (typeof rawPlain !== "string") return null;
        if (rawPlain.trim().length > 0) plain = rawPlain;
    }

    if (lines && lines.length > 0) {
        const variant: LyricsfileVariant = lines.some(line => line.words.length > 0) ? "word" : "line";
        return {...common, variant, lines};
    }

    if (plain !== undefined) {
        return {...common, variant: "plain", plain};
    }

    return null;
}

function firstNonEmptyLine(text: string): string | null {
    for (const rawLine of splitLines(text)) {
        const line = rawLine.trim();
        if (line.length > 0) return line;
    }
    return null;
}

const SNIFF_VERSION_LINE = /^version:\s*(['"])1\.0\1\s*$/;

/**
 * REQ-012 / VAL-007 embedded Lyricsfile detection: `description` (trimmed) equals the
 * marker, OR the first non-empty text line is `version: '1.0'` / `version: "1.0"` AND
 * the whole document parses per REQ-004. A marker on unparseable text is disregarded.
 */
export function detectEmbeddedLyricsfile(description: string, text: string): boolean {
    const isMarker = description.trim() === USLT_LYRICSFILE_MARKER;
    const firstLine = firstNonEmptyLine(text);
    const isSniff = firstLine !== null && SNIFF_VERSION_LINE.test(firstLine);

    if (!isMarker && !isSniff) return false;
    return parseLyricsfile(text) !== null;
}

// --- Payload conversion ----------------------------------------------------

function lyricsfileWordPayload(doc: ParsedLyricsfile): LyricsPayload {
    return {
        type: "wordSynchronized",
        language: doc.language,
        description: LYRICSFILE_DESCRIPTION,
        lines: (doc.lines ?? []).map(line => ({
            text: line.text,
            startMs: line.startMs,
            ...(line.endMs !== undefined ? {endMs: line.endMs} : {}),
            words: line.words.map(word => ({
                text: word.text,
                startMs: word.startMs,
                ...(word.endMs !== undefined ? {endMs: word.endMs} : {}),
            })),
        })),
    };
}

function lyricsfileSynchronizedPayload(doc: ParsedLyricsfile): LyricsPayload {
    return {
        type: "synchronized",
        language: doc.language,
        description: LYRICSFILE_DESCRIPTION,
        timestampFormat: TimestampFormat.milliseconds,
        contentType: LyricsContentType.lyrics,
        content: (doc.lines ?? []).map(line => [line.startMs, line.text]),
    };
}

function lyricsfilePlainPayload(doc: ParsedLyricsfile): LyricsPayload {
    return {
        type: "unsynchronized",
        language: doc.language,
        description: LYRICSFILE_DESCRIPTION,
        text: doc.plain ?? "",
    };
}

function lyricsfileToCandidate(doc: ParsedLyricsfile, rank: number, source: string): RankedLyricsCandidate {
    if (doc.variant === "word") {
        return {rank, source, payload: lyricsfileWordPayload(doc)};
    }
    if (doc.variant === "line") {
        return {rank, source, payload: lyricsfileSynchronizedPayload(doc)};
    }
    return {rank, source, payload: lyricsfilePlainPayload(doc)};
}

function lrcPayload(entries: LrcEntry[], language: string, description: string): LyricsPayload {
    return {
        type: "synchronized",
        language,
        description,
        timestampFormat: TimestampFormat.milliseconds,
        contentType: LyricsContentType.lyrics,
        content: entries.map(entry => [entry.timestampMs, entry.text]),
    };
}

// --- Tag tier --------------------------------------------------------------

/**
 * Extracts ranked tag-tier candidates (USLT embedded Lyricsfile, SYLT, USLT-LRC,
 * USLT plain) from already-parsed `music-metadata`. Pure; no filesystem access.
 */
export function getTagLyricsCandidates(metadata: IAudioMetadata | null): RankedLyricsCandidate[] {
    const entries = metadata?.common.lyrics;
    if (!entries?.length) return [];

    const candidates: RankedLyricsCandidate[] = [];

    // USLT (unsynchronized) entries: embedded Lyricsfile YAML -> LRC -> plain.
    for (const entry of entries) {
        const text = entry.text;
        if (!text?.length) continue;

        const description = entry.descriptor ?? "";
        const language = entry.language ?? "";

        if (detectEmbeddedLyricsfile(description, text)) {
            const doc = parseLyricsfile(text);
            if (doc) {
                if (doc.variant === "word") {
                    candidates.push({
                        rank: LYRICS_SOURCE_RANK.wordEmbeddedUsltLyricsfile,
                        source: "uslt-embedded-lyricsfile",
                        payload: lyricsfileWordPayload(doc),
                    });
                } else if (doc.variant === "line") {
                    // A parsed non-word embedded Lyricsfile is still line-synced content.
                    candidates.push({
                        rank: LYRICS_SOURCE_RANK.usltLrc,
                        source: "uslt-embedded-lyricsfile-line",
                        payload: lyricsfileSynchronizedPayload(doc),
                    });
                } else {
                    candidates.push({
                        rank: LYRICS_SOURCE_RANK.usltPlain,
                        source: "uslt-embedded-lyricsfile-plain",
                        payload: lyricsfilePlainPayload(doc),
                    });
                }
                continue;
            }
        }

        if (detectLrcText(text)) {
            const parsed = parseLrc(text);
            if (parsed && parsed.length > 0) {
                candidates.push({
                    rank: LYRICS_SOURCE_RANK.usltLrc,
                    source: "uslt-lrc",
                    payload: lrcPayload(parsed, language, description),
                });
                continue;
            }
        }

        candidates.push({
            rank: LYRICS_SOURCE_RANK.usltPlain,
            source: "uslt-plain",
            payload: {
                type: "unsynchronized",
                language,
                description,
                text,
            },
        });
    }

    // SYLT (synchronized) entries, mirroring the existing extraction logic.
    for (const entry of entries) {
        const syncText = entry.syncText;
        if (!syncText?.some(part => typeof part.timestamp === "number")) continue;

        candidates.push({
            rank: LYRICS_SOURCE_RANK.sylt,
            source: "sylt",
            payload: {
                type: "synchronized",
                language: entry.language ?? "",
                timestampFormat: entry.timeStampFormat ?? TimestampFormat.milliseconds,
                contentType: entry.contentType ?? LyricsContentType.lyrics,
                description: entry.descriptor ?? "",
                content: syncText
                    .filter((part): part is { text: string; timestamp: number } => typeof part.timestamp === "number")
                    .map((part): [number, string] => [part.timestamp, part.text]),
            },
        });
    }

    return candidates;
}

/** Pure tag-tier selection (SYLT-over-USLT extended with REQ-012/REQ-006 classification). */
export function getLyricsFromMetadata(metadata: IAudioMetadata | null): LyricsPayload | null {
    return selectWinningLyrics(getTagLyricsCandidates(metadata));
}

/** Pure selection of the highest-ranked candidate; ties keep the earlier candidate. */
export function selectWinningLyrics(candidates: RankedLyricsCandidate[]): LyricsPayload | null {
    if (candidates.length === 0) return null;
    let best = candidates[0]!;
    for (const candidate of candidates) {
        if (candidate.rank > best.rank) best = candidate;
    }
    return best.payload;
}

// --- Sidecar discovery & full resolution ----------------------------------

const LYRICSFILE_SUFFIXES = [".lyricsfile.yml", ".lyricsfile.yaml"] as const;
const LRC_SUFFIX = ".lrc";

/**
 * Finds a sidecar next to the audio file. Extension matching is case-insensitive;
 * an exact spelling is preferred when several case variants exist.
 */
async function findSidecar(dir: string, base: string, suffix: string): Promise<string | null> {
    const exactName = base + suffix;
    const lowerTarget = exactName.toLowerCase();

    let entries: string[];
    try {
        entries = await readdir(dir);
    } catch {
        return null;
    }

    const matches = entries.filter(name => name.toLowerCase() === lowerTarget);
    if (matches.length === 0) return null;

    matches.sort((a, b) => {
        if (a === exactName && b !== exactName) return -1;
        if (b === exactName && a !== exactName) return 1;
        return a.localeCompare(b);
    });

    return join(dir, matches[0]!);
}

async function readSidecarText(path: string, label: string): Promise<string | null> {
    try {
        const info = await stat(path);
        if (!info.isFile()) return null;
        if (info.size > MAX_SIDECAR_BYTES) {
            console.log(`Skipping ${label} at ${path}: exceeds ${MAX_SIDECAR_BYTES} byte limit`);
            return null;
        }
        return await readFile(path, "utf8");
    } catch (error) {
        console.log(`Skipping unreadable ${label} at ${path}: ${error instanceof Error ? error.message : String(error)}`);
        return null;
    }
}

async function defaultLoadMetadata(translatedPath: string): Promise<IAudioMetadata | null> {
    try {
        const file = Bun.file(translatedPath);
        if (!(await file.exists())) {
            console.log(`Error: Translated file "${translatedPath}" does not exist`);
            return null;
        }
        return await parseWebStream(file.stream());
    } catch (error) {
        console.log(`Error: Failed to parse ${translatedPath}: ${error}`);
        return null;
    }
}

/**
 * Resolves the winning lyrics payload for a local (already path-translated) audio file.
 * Implements the amended REQ-001 order:
 *   word-synced: (1a) .lyricsfile sidecar with words, (1b) USLT-embedded Lyricsfile YAML
 *   line-synced: (2a) .lyricsfile sidecar with lines, (2b) .lrc sidecar,
 *                (2c) SYLT, (2d) USLT-LRC
 *   plain:       (3a) .lyricsfile sidecar with plain only, (3b) USLT plain
 */
export async function resolveLyricsSource(
    translatedPath: string,
    options: ResolveLyricsOptions = {},
): Promise<LyricsPayload | null> {
    const candidates: RankedLyricsCandidate[] = [];

    const dir = dirname(translatedPath);
    const fileName = basename(translatedPath);
    const extension = extname(fileName);
    const base = extension.length > 0 ? fileName.slice(0, -extension.length) : fileName;

    if (base.length > 0) {
        // REQ-002: .lyricsfile.yml before .lyricsfile.yaml (case-insensitive extensions).
        // A malformed first file is skipped and resolution falls through to the next source.
        for (const suffix of LYRICSFILE_SUFFIXES) {
            const sidecarPath = await findSidecar(dir, base, suffix);
            if (!sidecarPath) continue;

            const text = await readSidecarText(sidecarPath, "lyricsfile sidecar");
            if (text === null) continue;

            const doc = parseLyricsfile(text);
            if (!doc) {
                console.log(`Skipping invalid lyricsfile sidecar at ${sidecarPath}`);
                continue;
            }

            const rank = doc.variant === "word"
                ? LYRICS_SOURCE_RANK.wordLyricsfileSidecar
                : doc.variant === "line"
                    ? LYRICS_SOURCE_RANK.lineLyricsfileSidecar
                    : LYRICS_SOURCE_RANK.plainLyricsfileSidecar;
            candidates.push(lyricsfileToCandidate(doc, rank, "lyricsfile-sidecar"));
            // First valid lyricsfile sidecar wins deterministically (yml before yaml).
            break;
        }

        // REQ-003: .lrc sidecar (case-insensitive extension).
        const lrcPath = await findSidecar(dir, base, LRC_SUFFIX);
        if (lrcPath) {
            const text = await readSidecarText(lrcPath, "lrc sidecar");
            if (text !== null) {
                const entries = parseLrc(text);
                if (entries && entries.length > 0) {
                    candidates.push({
                        rank: LYRICS_SOURCE_RANK.lrcSidecar,
                        source: "lrc-sidecar",
                        payload: lrcPayload(entries, "", LRC_DESCRIPTION),
                    });
                } else {
                    console.log(`Skipping invalid lrc sidecar at ${lrcPath}`);
                }
            }
        }
    }

    // Tag tier (SYLT / USLT with LRC & embedded Lyricsfile classification).
    let metadata = options.metadata;
    if (metadata === undefined) {
        const loader = options.loadMetadata ?? defaultLoadMetadata;
        try {
            metadata = await loader(translatedPath);
        } catch (error) {
            console.log(`Error: Failed to load metadata for ${translatedPath}: ${error}`);
            metadata = null;
        }
    }
    candidates.push(...getTagLyricsCandidates(metadata));

    return selectWinningLyrics(candidates);
}
