import {afterEach, describe, expect, test} from "bun:test";
import {existsSync} from "node:fs";
import {mkdtemp, readFile, rm, writeFile} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {type IAudioMetadata, LyricsContentType, TimestampFormat} from "music-metadata";
import {
    detectEmbeddedLyricsfile,
    detectLrcText,
    getLyricsFromMetadata,
    LRC_MAJORITY_THRESHOLD,
    LRC_MIN_TAGGED_LINES,
    LYRICS_SOURCE_RANK,
    MAX_SIDECAR_BYTES,
    parseLrc,
    parseLyricsfile,
    resolveLyricsSource,
    selectWinningLyrics,
    USLT_LYRICSFILE_MARKER,
    type LyricsPayload,
    type RankedLyricsCandidate,
} from "./lyrics-source";

const FIXTURE_DIR = join(import.meta.dir, "../../testdata/lyrics");

async function fixture(name: string): Promise<string> {
    return readFile(join(FIXTURE_DIR, name), "utf8");
}

const tempDirs: string[] = [];

async function makeTempDir(): Promise<string> {
    const base = existsSync("/tmp/opencode") ? "/tmp/opencode" : tmpdir();
    const dir = await mkdtemp(join(base, "cover-loader-lyrics-"));
    tempDirs.push(dir);
    return dir;
}

afterEach(async () => {
    while (tempDirs.length > 0) {
        const dir = tempDirs.pop()!;
        await rm(dir, {recursive: true, force: true});
    }
});

interface FakeLyricsEntry {
    descriptor?: string;
    language?: string;
    text?: string;
    syncText?: Array<{ text: string; timestamp?: number }>;
    contentType?: number;
    timeStampFormat?: number;
}

function metadataWithLyrics(entries: FakeLyricsEntry[]): IAudioMetadata {
    return {
        common: {
            lyrics: entries.map(entry => ({
                descriptor: entry.descriptor,
                language: entry.language,
                text: entry.text,
                syncText: entry.syncText ?? [],
                contentType: entry.contentType ?? LyricsContentType.lyrics,
                timeStampFormat: entry.timeStampFormat ?? TimestampFormat.milliseconds,
            })),
        },
    } as unknown as IAudioMetadata;
}

function syltEntry(descriptor = "sylt-desc"): FakeLyricsEntry {
    return {
        descriptor,
        language: "eng",
        contentType: LyricsContentType.lyrics,
        timeStampFormat: TimestampFormat.milliseconds,
        syncText: [
            {text: "SYLT line one", timestamp: 100},
            {text: "SYLT line two", timestamp: 200},
        ],
    };
}

async function createTrack(dir: string, name = "song.mp3"): Promise<string> {
    const path = join(dir, name);
    await writeFile(path, "dummy audio file; metadata is injected in tests");
    return path;
}

describe("parseLrc", () => {
    test("parses the shared sample.lrc fixture (multi-tag, fractions, metadata/untagged ignored)", async () => {
        const text = await fixture("sample.lrc");
        expect(parseLrc(text)).toEqual([
            {timestampMs: 12000, text: "Chorus line"},
            {timestampMs: 15505, text: "Second line"},
            {timestampMs: 20000, text: "No fraction line"},
            {timestampMs: 105300, text: "Chorus line"},
        ]);
    });

    test("handles BOM, CRLF, comma fractions, multi-tags, enhanced-LRC stripping and sorting", () => {
        const text = "\uFEFF[00:05.5]Later\r\n" +
            "[00:01.5][00:02,25]Hello <00:01.50>world\r\n" +
            "[00:03.005]Third\r\n" +
            "[00:60.00]Invalid seconds\r\n" +
            "[ti:Ignored]\r\n" +
            "[offset:+500]\r\n" +
            "plain untagged line\r\n";
        expect(parseLrc(text)).toEqual([
            {timestampMs: 1500, text: "Hello world"},
            {timestampMs: 2250, text: "Hello world"},
            {timestampMs: 3005, text: "Third"},
            {timestampMs: 5500, text: "Later"},
        ]);
    });

    test("does not apply [offset:]", () => {
        expect(parseLrc("[offset:-1000]\n[00:01.00]Line")).toEqual([
            {timestampMs: 1000, text: "Line"},
        ]);
    });

    test("returns null when there are no tagged lines", () => {
        expect(parseLrc("just prose\n[ti:Title]\n[00:99]invalid")).toBeNull();
    });

    test("clamps timestamps above u32::MAX", () => {
        expect(parseLrc("[9999999:00]Huge")).toEqual([
            {timestampMs: 0xffff_ffff, text: "Huge"},
        ]);
    });
});

describe("detectLrcText (VAL-002)", () => {
    test("named threshold constants", () => {
        expect(LRC_MIN_TAGGED_LINES).toBe(2);
        expect(LRC_MAJORITY_THRESHOLD).toBe(0.5);
    });

    test("positive: two tagged non-empty lines", () => {
        expect(detectLrcText("[00:01.00]One\n[00:02.00]Two")).toBe(true);
    });

    test("positive: strict majority (2 tagged, 1 untagged)", () => {
        expect(detectLrcText("[00:01.00]One\n[00:02.00]Two\nuntagged")).toBe(true);
    });

    test("negative: exactly half tagged is not a strict majority", () => {
        expect(detectLrcText("[00:01.00]One\n[00:02.00]Two\nuntagged\nmore prose")).toBe(false);
    });

    test("negative: only one tagged line", () => {
        expect(detectLrcText("[00:01.00]One\nuntagged")).toBe(false);
    });

    test("negative: prose merely mentioning a timestamp mid-line", () => {
        const text = "At [00:12.00] the chorus starts\nand it is mentioned again at [00:15.00]\n" +
            "Prose lyrics continue here\nMore prose lyrics here";
        expect(detectLrcText(text)).toBe(false);
    });

    test("negative: sample.lrc metadata lines count as untagged non-empty lines", async () => {
        // 4 tagged lines out of 11 non-empty lines (6 metadata + 1 untagged credit) = not a majority.
        expect(detectLrcText(await fixture("sample.lrc"))).toBe(false);
    });

    test("negative: empty text", () => {
        expect(detectLrcText("")).toBe(false);
    });
});

describe("parseLyricsfile (REQ-004 / shared fixtures)", () => {
    test("word-synced fixture -> word variant with word timings", async () => {
        const parsed = parseLyricsfile(await fixture("word-synced.lyricsfile.yml"));
        expect(parsed).not.toBeNull();
        expect(parsed!.version).toBe("1.0");
        expect(parsed!.variant).toBe("word");
        expect(parsed!.language).toBe("en");
        expect(parsed!.lines).toHaveLength(2);
        expect(parsed!.lines![0]).toEqual({
            text: "Hello fixture world",
            startMs: 1200,
            endMs: 2800,
            words: [
                {text: "Hello ", startMs: 1200, endMs: 1900},
                {text: "fixture ", startMs: 1900, endMs: 2400},
                {text: "world", startMs: 2400, endMs: 2800},
            ],
        });
        // Word-less lines are kept; any non-empty words anywhere makes the document word-synced.
        expect(parsed!.lines![1]).toEqual({
            text: "Second line carries no word timing",
            startMs: 4000,
            endMs: 6000,
            words: [],
        });
    });

    test("line-synced fixture -> line variant", async () => {
        const parsed = parseLyricsfile(await fixture("line-synced.lyricsfile.yml"));
        expect(parsed).not.toBeNull();
        expect(parsed!.variant).toBe("line");
        expect(parsed!.language).toBe("en");
        expect(parsed!.lines).toEqual([
            {text: "First line", startMs: 1000, endMs: 2000, words: []},
            {text: "Second line", startMs: 2500, endMs: 4000, words: []},
        ]);
    });

    test("plain-only fixture -> plain variant", async () => {
        const parsed = parseLyricsfile(await fixture("plain-only.lyricsfile.yml"));
        expect(parsed).not.toBeNull();
        expect(parsed!.variant).toBe("plain");
        expect(parsed!.language).toBe("");
        expect(parsed!.plain).toBe("First plain line\nSecond plain line\n");
    });

    test("instrumental fixture -> no lyrics (null)", async () => {
        expect(parseLyricsfile(await fixture("instrumental.lyricsfile.yml"))).toBeNull();
    });

    test("bad-version fixture -> null", async () => {
        expect(parseLyricsfile(await fixture("bad-version.lyricsfile.yml"))).toBeNull();
    });

    test("duplicate-key fixture -> null", async () => {
        expect(parseLyricsfile(await fixture("duplicate-key.lyricsfile.yml"))).toBeNull();
    });

    test("rejects unquoted numeric version, multiple documents, custom tags, oversized input", async () => {
        const word = await fixture("word-synced.lyricsfile.yml");
        expect(parseLyricsfile(word.replace("version: '1.0'", "version: 1.0"))).toBeNull();
        expect(parseLyricsfile(word + "\n---\nversion: '1.0'\nplain: |\n  second doc\n")).toBeNull();
        expect(parseLyricsfile("version: '1.0'\nmetadata: !custom value\nplain: |\n  hello\n")).toBeNull();
        const oversized = "version: '1.0'\nplain: |\n" + "a".repeat(MAX_SIDECAR_BYTES);
        expect(parseLyricsfile(oversized)).toBeNull();
    });

    test("rejects empty lines sequence, accepts BOM and CRLF", async () => {
        expect(parseLyricsfile("version: '1.0'\nlines: []\n")).toBeNull();
        const crlf = "\uFEFF" + (await fixture("line-synced.lyricsfile.yml")).replace(/\n/g, "\r\n");
        expect(parseLyricsfile(crlf)?.variant).toBe("line");
    });
});

describe("detectEmbeddedLyricsfile (REQ-012 / VAL-007)", () => {
    test("marker hit on a parseable document (marker trimmed)", async () => {
        const word = await fixture("word-synced.lyricsfile.yml");
        expect(detectEmbeddedLyricsfile(`  ${USLT_LYRICSFILE_MARKER}  `, word)).toBe(true);
    });

    test("marker on garbage is disregarded", () => {
        expect(detectEmbeddedLyricsfile(USLT_LYRICSFILE_MARKER, "not yaml at all")).toBe(false);
        expect(detectEmbeddedLyricsfile(USLT_LYRICSFILE_MARKER, "plain prose lyrics\nwithout tags")).toBe(false);
    });

    test("sniff hit with single and double quoted version line", async () => {
        const word = await fixture("word-synced.lyricsfile.yml");
        expect(detectEmbeddedLyricsfile("", word)).toBe(true);
        expect(detectEmbeddedLyricsfile("not-marker", word.replace("version: '1.0'", 'version: "1.0"'))).toBe(true);
        expect(detectEmbeddedLyricsfile("", "\n\nversion: '1.0'\nplain: |\n  hello\n")).toBe(true);
    });

    test("prose starting with a version-like line stays plain", () => {
        expect(detectEmbeddedLyricsfile("", "version: '1.0'\nThis is prose about a song.\nNothing else.")).toBe(false);
        expect(detectEmbeddedLyricsfile("", "version: 1.0\nplain: |\n  hello\n")).toBe(false);
    });

    test("valid YAML not starting with version is only accepted via marker", async () => {
        const reordered = "metadata:\n  language: en\nversion: '1.0'\nplain: |\n  hello\n";
        expect(detectEmbeddedLyricsfile("", reordered)).toBe(false);
        expect(detectEmbeddedLyricsfile(USLT_LYRICSFILE_MARKER, reordered)).toBe(true);
    });
});

describe("tag-tier classification (pure getLyricsFromMetadata)", () => {
    test("no lyrics -> null", () => {
        expect(getLyricsFromMetadata(null)).toBeNull();
        expect(getLyricsFromMetadata(metadataWithLyrics([]))).toBeNull();
    });

    test("AC-003: SYLT beats plain USLT", () => {
        const payload = getLyricsFromMetadata(metadataWithLyrics([
            {descriptor: "uslt", language: "eng", text: "Plain USLT lyrics"},
            syltEntry(),
        ]));
        expect(payload).not.toBeNull();
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).description).toBe("sylt-desc");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).content).toEqual([
            [100, "SYLT line one"],
            [200, "SYLT line two"],
        ]);
    });

    test("AC-004: USLT text classified as LRC becomes synchronized with parsed entries", () => {
        const payload = getLyricsFromMetadata(metadataWithLyrics([
            {
                descriptor: "uslt-desc",
                language: "eng",
                text: "[ti:Title]\n[00:12.00][01:45.30]Chorus line\n[00:15.505]Second line\n[00:20]Third line",
            },
        ]));
        expect(payload).toEqual({
            type: "synchronized",
            language: "eng",
            description: "uslt-desc",
            timestampFormat: TimestampFormat.milliseconds,
            contentType: LyricsContentType.lyrics,
            content: [
                [12000, "Chorus line"],
                [15505, "Second line"],
                [20000, "Third line"],
                [105300, "Chorus line"],
            ],
        });
    });

    test("AC-005: USLT plain prose stays unsynchronized", () => {
        const payload = getLyricsFromMetadata(metadataWithLyrics([
            {descriptor: "plain-desc", language: "eng", text: "Line one of prose\nLine two of prose"},
        ]));
        expect(payload).toEqual({
            type: "unsynchronized",
            language: "eng",
            description: "plain-desc",
            text: "Line one of prose\nLine two of prose",
        });
    });

    test("REQ-001: SYLT beats USLT-LRC", () => {
        const payload = getLyricsFromMetadata(metadataWithLyrics([
            {descriptor: "lrc", language: "eng", text: "[00:01.00]One\n[00:02.00]Two"},
            syltEntry(),
        ]));
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).description).toBe("sylt-desc");
    });

    test("AC-018: USLT embedded word-synced Lyricsfile (marker) beats SYLT", async () => {
        const word = await fixture("word-synced.lyricsfile.yml");
        const payload = getLyricsFromMetadata(metadataWithLyrics([
            syltEntry(),
            {descriptor: USLT_LYRICSFILE_MARKER, language: "eng", text: word},
        ]));
        expect(payload).not.toBeNull();
        expect(payload!.type).toBe("wordSynchronized");
        const wordPayload = payload as Extract<LyricsPayload, {type: "wordSynchronized"}>;
        expect(wordPayload.language).toBe("en");
        expect(wordPayload.description).toBe("lyricsfile");
        expect(wordPayload.lines).toHaveLength(2);
        expect(wordPayload.lines[0]!.words).toHaveLength(3);
        expect(wordPayload.lines[0]!.words[0]).toEqual({text: "Hello ", startMs: 1200, endMs: 1900});
    });

    test("AC-018: USLT embedded word-synced Lyricsfile (sniff) beats SYLT", async () => {
        const word = await fixture("word-synced.lyricsfile.yml");
        const payload = getLyricsFromMetadata(metadataWithLyrics([
            syltEntry(),
            {descriptor: "", language: "eng", text: word},
        ]));
        expect(payload!.type).toBe("wordSynchronized");
    });

    test("AC-015: marker on garbage falls through to LRC/plain classification", () => {
        const payload = getLyricsFromMetadata(metadataWithLyrics([
            {descriptor: USLT_LYRICSFILE_MARKER, language: "eng", text: "[00:01.00]One\n[00:02.00]Two"},
        ]));
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).content).toEqual([
            [1000, "One"],
            [2000, "Two"],
        ]);
    });

    test("marker on garbage plain text stays unsynchronized", () => {
        const payload = getLyricsFromMetadata(metadataWithLyrics([
            {descriptor: USLT_LYRICSFILE_MARKER, language: "eng", text: "Still just prose lyrics"},
        ]));
        expect(payload).toEqual({
            type: "unsynchronized",
            language: "eng",
            description: USLT_LYRICSFILE_MARKER,
            text: "Still just prose lyrics",
        });
    });
});

describe("selectWinningLyrics (pure precedence)", () => {
    function payloadFor(label: string): LyricsPayload {
        return {type: "unsynchronized", language: "", description: label, text: label};
    }

    test("amended REQ-001 rank order", () => {
        expect(LYRICS_SOURCE_RANK.wordLyricsfileSidecar).toBeGreaterThan(LYRICS_SOURCE_RANK.wordEmbeddedUsltLyricsfile);
        expect(LYRICS_SOURCE_RANK.wordEmbeddedUsltLyricsfile).toBeGreaterThan(LYRICS_SOURCE_RANK.lineLyricsfileSidecar);
        expect(LYRICS_SOURCE_RANK.lineLyricsfileSidecar).toBeGreaterThan(LYRICS_SOURCE_RANK.lrcSidecar);
        expect(LYRICS_SOURCE_RANK.lrcSidecar).toBeGreaterThan(LYRICS_SOURCE_RANK.sylt);
        expect(LYRICS_SOURCE_RANK.sylt).toBeGreaterThan(LYRICS_SOURCE_RANK.usltLrc);
        expect(LYRICS_SOURCE_RANK.usltLrc).toBeGreaterThan(LYRICS_SOURCE_RANK.plainLyricsfileSidecar);
        expect(LYRICS_SOURCE_RANK.plainLyricsfileSidecar).toBeGreaterThan(LYRICS_SOURCE_RANK.usltPlain);
    });

    test("every non-empty subset of the 5 canonical ranks selects the highest", () => {
        const ranks = [
            LYRICS_SOURCE_RANK.wordLyricsfileSidecar,
            LYRICS_SOURCE_RANK.wordEmbeddedUsltLyricsfile,
            LYRICS_SOURCE_RANK.lineLyricsfileSidecar,
            LYRICS_SOURCE_RANK.lrcSidecar,
            LYRICS_SOURCE_RANK.sylt,
            LYRICS_SOURCE_RANK.usltLrc,
            LYRICS_SOURCE_RANK.plainLyricsfileSidecar,
            LYRICS_SOURCE_RANK.usltPlain,
        ];
        for (let mask = 1; mask < (1 << ranks.length); mask++) {
            const candidates: RankedLyricsCandidate[] = [];
            let expectedRank = -1;
            let expectedPayload: LyricsPayload | null = null;
            for (let i = 0; i < ranks.length; i++) {
                if ((mask & (1 << i)) === 0) continue;
                const rank = ranks[i]!;
                const payload = payloadFor(`rank-${rank}`);
                candidates.push({rank, source: `s-${rank}`, payload});
                if (rank > expectedRank) {
                    expectedRank = rank;
                    expectedPayload = payload;
                }
            }
            expect(selectWinningLyrics(candidates)).toBe(expectedPayload);
        }
    });

    test("empty candidate list -> null; ties keep the earlier candidate", () => {
        expect(selectWinningLyrics([])).toBeNull();
        const first = payloadFor("first");
        const second = payloadFor("second");
        expect(selectWinningLyrics([
            {rank: 10, source: "a", payload: first},
            {rank: 10, source: "b", payload: second},
        ])).toBe(first);
    });
});

describe("resolveLyricsSource with temp directories", () => {
    test("AC-001: word-synced .lyricsfile.yml sidecar beats lrc/SYLT/USLT/embedded YAML", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        const word = await fixture("word-synced.lyricsfile.yml");
        await writeFile(join(dir, "song.lyricsfile.yml"), word);
        await writeFile(join(dir, "song.lrc"), await fixture("sample.lrc"));

        const metadata = metadataWithLyrics([
            syltEntry(),
            {descriptor: "uslt-lrc", language: "eng", text: "[00:01.00]One\n[00:02.00]Two"},
            {descriptor: USLT_LYRICSFILE_MARKER, language: "eng", text: word},
        ]);

        const payload = await resolveLyricsSource(track, {metadata});
        expect(payload!.type).toBe("wordSynchronized");
        const wordPayload = payload as Extract<LyricsPayload, {type: "wordSynchronized"}>;
        expect(wordPayload.description).toBe("lyricsfile");
        expect(wordPayload.language).toBe("en");
        expect(wordPayload.lines[0]!.text).toBe("Hello fixture world");
    });

    test("REQ-002: .lyricsfile.yml wins over .lyricsfile.yaml when both exist", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.lyricsfile.yml"), (await fixture("word-synced.lyricsfile.yml")).replace("language: 'en'", "language: 'yml'"));
        await writeFile(join(dir, "song.lyricsfile.yaml"), (await fixture("word-synced.lyricsfile.yml")).replace("language: 'en'", "language: 'yaml'"));

        const payload = await resolveLyricsSource(track, {metadata: null});
        expect(payload!.type).toBe("wordSynchronized");
        expect((payload as Extract<LyricsPayload, {type: "wordSynchronized"}>).language).toBe("yml");
    });

    test("REQ-002: .lyricsfile.yaml is used when no .yml exists; malformed .yml falls through to .yaml", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.lyricsfile.yaml"), await fixture("line-synced.lyricsfile.yml"));

        let payload = await resolveLyricsSource(track, {metadata: null});
        expect(payload).toEqual({
            type: "synchronized",
            language: "en",
            description: "lyricsfile",
            timestampFormat: TimestampFormat.milliseconds,
            contentType: LyricsContentType.lyrics,
            content: [[1000, "First line"], [2500, "Second line"]],
        });

        await writeFile(join(dir, "song.lyricsfile.yml"), await fixture("bad-version.lyricsfile.yml"));
        payload = await resolveLyricsSource(track, {metadata: null});
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).content).toEqual([
            [1000, "First line"],
            [2500, "Second line"],
        ]);
    });

    test("REQ-002/003: sidecar extension matching is case-insensitive", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.LYRICSFILE.YML"), await fixture("word-synced.lyricsfile.yml"));

        let payload = await resolveLyricsSource(track, {metadata: null});
        expect(payload!.type).toBe("wordSynchronized");

        const dir2 = await makeTempDir();
        const track2 = await createTrack(dir2);
        await writeFile(join(dir2, "song.LRC"), await fixture("sample.lrc"));
        payload = await resolveLyricsSource(track2, {metadata: null});
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).content).toEqual([
            [12000, "Chorus line"],
            [15505, "Second line"],
            [20000, "No fraction line"],
            [105300, "Chorus line"],
        ]);
    });

    test("AC-002: .lrc sidecar beats SYLT and USLT-LRC", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.lrc"), await fixture("sample.lrc"));
        const metadata = metadataWithLyrics([
            syltEntry(),
            {descriptor: "uslt-lrc", language: "eng", text: "[00:01.00]Tag line\n[00:02.00]Second tag line"},
        ]);

        const payload = await resolveLyricsSource(track, {metadata});
        expect(payload).toEqual({
            type: "synchronized",
            language: "",
            description: "lrc",
            timestampFormat: TimestampFormat.milliseconds,
            contentType: LyricsContentType.lyrics,
            content: [
                [12000, "Chorus line"],
                [15505, "Second line"],
                [20000, "No fraction line"],
                [105300, "Chorus line"],
            ],
        });
    });

    test("AC-003: without sidecars SYLT wins over USLT", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        const metadata = metadataWithLyrics([
            {descriptor: "plain", language: "eng", text: "Plain USLT"},
            syltEntry(),
        ]);

        const payload = await resolveLyricsSource(track, {metadata});
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).description).toBe("sylt-desc");
    });

    test("line-synced .lyricsfile sidecar beats .lrc sidecar", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.lyricsfile.yml"), await fixture("line-synced.lyricsfile.yml"));
        await writeFile(join(dir, "song.lrc"), await fixture("sample.lrc"));

        const payload = await resolveLyricsSource(track, {metadata: null});
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).description).toBe("lyricsfile");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).content).toEqual([
            [1000, "First line"],
            [2500, "Second line"],
        ]);
    });

    test("plain-only .lyricsfile sidecar loses to .lrc sidecar", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.lyricsfile.yml"), await fixture("plain-only.lyricsfile.yml"));
        await writeFile(join(dir, "song.lrc"), await fixture("sample.lrc"));

        const payload = await resolveLyricsSource(track, {metadata: null});
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).description).toBe("lrc");
    });

    test("AC-019: plain-only sidecar loses to SYLT", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.lyricsfile.yml"), await fixture("plain-only.lyricsfile.yml"));
        const metadata = metadataWithLyrics([syltEntry()]);

        const payload = await resolveLyricsSource(track, {metadata});
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).description).toBe("sylt-desc");
    });

    test("AC-019: plain-only sidecar beats plain USLT", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.lyricsfile.yml"), await fixture("plain-only.lyricsfile.yml"));
        const metadata = metadataWithLyrics([
            {descriptor: "uslt-plain", language: "eng", text: "USLT plain text"},
        ]);

        const payload = await resolveLyricsSource(track, {metadata});
        expect(payload).toEqual({
            type: "unsynchronized",
            language: "",
            description: "lyricsfile",
            text: "First plain line\nSecond plain line\n",
        });
    });

    test("AC-013: .lyricsfile sidecar wins over embedded word-synced USLT YAML", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        const sidecar = (await fixture("word-synced.lyricsfile.yml")).replace("language: 'en'", "language: 'sidecar'");
        await writeFile(join(dir, "song.lyricsfile.yml"), sidecar);
        const metadata = metadataWithLyrics([
            syltEntry(),
            {descriptor: USLT_LYRICSFILE_MARKER, language: "eng", text: await fixture("word-synced.lyricsfile.yml")},
        ]);

        const payload = await resolveLyricsSource(track, {metadata});
        expect(payload!.type).toBe("wordSynchronized");
        expect((payload as Extract<LyricsPayload, {type: "wordSynchronized"}>).language).toBe("sidecar");
    });

    test("plain-only sidecar loses to embedded word-synced USLT YAML", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.lyricsfile.yml"), await fixture("plain-only.lyricsfile.yml"));
        const metadata = metadataWithLyrics([
            {descriptor: USLT_LYRICSFILE_MARKER, language: "eng", text: await fixture("word-synced.lyricsfile.yml")},
        ]);

        const payload = await resolveLyricsSource(track, {metadata});
        expect(payload!.type).toBe("wordSynchronized");
    });

    test("AC-006: malformed/oversized sidecars are skipped and resolution falls through", async () => {
        // Duplicate-key sidecar falls through to SYLT.
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.lyricsfile.yml"), await fixture("duplicate-key.lyricsfile.yml"));
        let payload = await resolveLyricsSource(track, {metadata: metadataWithLyrics([syltEntry()])});
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).description).toBe("sylt-desc");

        // Oversized sidecar falls through to .lrc.
        const dir2 = await makeTempDir();
        const track2 = await createTrack(dir2);
        await writeFile(join(dir2, "song.lyricsfile.yml"), "version: '1.0'\nplain: |\n" + "a".repeat(MAX_SIDECAR_BYTES + 1));
        await writeFile(join(dir2, "song.lrc"), await fixture("sample.lrc"));
        payload = await resolveLyricsSource(track2, {metadata: null});
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).description).toBe("lrc");

        // Bad-version .yml falls through to .lrc.
        const dir3 = await makeTempDir();
        const track3 = await createTrack(dir3);
        await writeFile(join(dir3, "song.lyricsfile.yml"), await fixture("bad-version.lyricsfile.yml"));
        await writeFile(join(dir3, "song.lrc"), await fixture("sample.lrc"));
        payload = await resolveLyricsSource(track3, {metadata: null});
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).description).toBe("lrc");
    });

    test("AC-013/AC-004: no sidecars -> USLT embedded YAML and USLT-LRC classification still work", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        const metadata = metadataWithLyrics([
            {descriptor: USLT_LYRICSFILE_MARKER, language: "eng", text: await fixture("word-synced.lyricsfile.yml")},
        ]);
        let payload = await resolveLyricsSource(track, {metadata});
        expect(payload!.type).toBe("wordSynchronized");

        const metadata2 = metadataWithLyrics([
            {descriptor: "uslt-lrc", language: "eng", text: "[00:01.00]One\n[00:02.00]Two"},
        ]);
        payload = await resolveLyricsSource(track, {metadata: metadata2});
        expect(payload!.type).toBe("synchronized");
        expect((payload as Extract<LyricsPayload, {type: "synchronized"}>).content).toEqual([
            [1000, "One"],
            [2000, "Two"],
        ]);
    });

    test("metadata option: injected metadata is used when provided; loadMetadata used otherwise", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        let loaderCalls = 0;
        const loader = async () => {
            loaderCalls++;
            return metadataWithLyrics([syltEntry()]);
        };

        const fromInjected = await resolveLyricsSource(track, {
            metadata: metadataWithLyrics([{descriptor: "p", language: "eng", text: "Plain"}]),
            loadMetadata: loader,
        });
        expect(fromInjected!.type).toBe("unsynchronized");
        expect(loaderCalls).toBe(0);

        const fromLoader = await resolveLyricsSource(track, {loadMetadata: loader});
        expect(fromLoader!.type).toBe("synchronized");
        expect((fromLoader as Extract<LyricsPayload, {type: "synchronized"}>).description).toBe("sylt-desc");
        expect(loaderCalls).toBe(1);
    });

    test("missing directory / missing sidecars / no tags -> null without throwing", async () => {
        const missing = join(await makeTempDir(), "does-not-exist", "song.mp3");
        expect(await resolveLyricsSource(missing, {metadata: null})).toBeNull();

        const dir = await makeTempDir();
        const track = await createTrack(dir);
        expect(await resolveLyricsSource(track, {metadata: null})).toBeNull();
    });

    test("wordSynchronized JSON payload uses the camelCase serde contract", async () => {
        const dir = await makeTempDir();
        const track = await createTrack(dir);
        await writeFile(join(dir, "song.lyricsfile.yml"), await fixture("word-synced.lyricsfile.yml"));

        const payload = await resolveLyricsSource(track, {metadata: null});
        const json = JSON.parse(JSON.stringify(payload));
        expect(json).toEqual({
            type: "wordSynchronized",
            language: "en",
            description: "lyricsfile",
            lines: [
                {
                    text: "Hello fixture world",
                    startMs: 1200,
                    endMs: 2800,
                    words: [
                        {text: "Hello ", startMs: 1200, endMs: 1900},
                        {text: "fixture ", startMs: 1900, endMs: 2400},
                        {text: "world", startMs: 2400, endMs: 2800},
                    ],
                },
                {
                    text: "Second line carries no word timing",
                    startMs: 4000,
                    endMs: 6000,
                    words: [],
                },
            ],
        });
        // Exactly camelCase fields as expected by DI's Rust serde rename_all_fields = "camelCase".
        expect(Object.keys(json)).toEqual(["type", "language", "description", "lines"]);
        expect(Object.keys(json.lines[0])).toEqual(["text", "startMs", "endMs", "words"]);
        expect(Object.keys(json.lines[0].words[0])).toEqual(["text", "startMs", "endMs"]);
    });
});
