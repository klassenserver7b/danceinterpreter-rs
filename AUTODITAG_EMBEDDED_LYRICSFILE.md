# Embed word-synced lyrics (Lyricsfile 1.0) in MP3 USLT frames with description `LYRICSFILE`

## Summary

Danceinterpreter-RS (DI) can display karaoke-style **word-synced lyrics** sourced from an MP3 file alone — no sidecar files required — if the MP3 embeds a complete Lyricsfile 1.0 YAML document inside an ID3 `USLT` frame whose `description` is exactly `LYRICSFILE`.

**What we ask of AutoDITag-Web:**

1. When writing word-synced lyrics for an MP3, embed the full Lyricsfile 1.0 YAML document into the `USLT` frame using the contract below.
2. Where sidecar files are acceptable, alternatively (and preferably) write `<basename>.lyricsfile.yml` next to the audio file — see the sidecar section below.

DI already consumes both forms. Nothing else needs to change outside the tagging/writing side.

Upstream format reference: <https://github.com/tranxuanthang/lyricsfile/blob/main/SPECIFICATION.md>

## Write contract: embedded `USLT` frame

Write a single ID3v2 `USLT` frame with:

| Field | Required value |
|---|---|
| `description` | Exactly the string `LYRICSFILE` (ASCII, no extra text; DI compares after trimming whitespace) |
| `language` | Set to the lyrics' ISO language code (e.g. `eng`, or `und` if unknown) |
| `text` | One complete Lyricsfile 1.0 YAML document (see below) |

Text encoding and document rules:

- The `USLT` text MUST be **UTF-8 without BOM**.
- The text MUST be **one single YAML document** (no `---` multi-document streams; a single leading document marker is tolerable but unnecessary).
- `version` MUST be the exact string `"1.0"` (YAML `version: "1.0"` or `version: '1.0'`; it is a string, not a number).
- `metadata` SHOULD include at least `title`, `artist`, and `language` (the `language` field is used as the lyrics language by DI).
- `lines` MUST contain the timed lines with `start_ms` and optional `end_ms`.
- Each line MAY have a `words` array of `{ text, start_ms, end_ms? }` entries. **For word-sync, `words` is mandatory** on at least the synchronized lines. Joining every `words[].text` in order MUST reproduce the line's `text` exactly, including spaces (e.g. `"A "`, `"synchronized "`, `"lyric "`, `"line"`).
- All timestamps are non-negative integers in milliseconds.
- Do not use custom YAML tags/anchors, and do not use duplicate keys (DI rejects such files).
- Keep the document under 1 MiB (DI rejects larger payloads).

Minimal shape:

```yaml
version: "1.0"
metadata:
  title: "..."
  artist: "..."
  language: "en"
lines:
  - text: "Line text"
    start_ms: 12000
    end_ms: 15500
    words:
      - { text: "Line ", start_ms: 12000, end_ms: 12800 }
      - { text: "text",  start_ms: 12800, end_ms: 15500 }
```

## How Danceinterpreter detects an embedded Lyricsfile

DI treats a `USLT` frame as embedded Lyricsfile YAML when **either** rule matches:

1. **Marker (preferred):** the frame's `description` equals `LYRICSFILE` (compared after trimming).
2. **Fallback sniff:** the first non-empty line of the frame's text is `version: "1.0"` (single or double quotes accepted) **and** the whole document parses as a valid Lyricsfile 1.0 document.

If the marker is present but the text fails to parse, the marker is ignored and the frame falls back to ordinary LRC/plain-text handling. Therefore: set the marker **and** make sure the YAML is valid.

## Source resolution order in Danceinterpreter

DI picks the best available lyrics source for a track in this order (highest first):

1. **Word-synced**
   1. `<basename>.lyricsfile.yml` / `.lyricsfile.yaml` sidecar containing `words`
   2. Embedded Lyricsfile YAML in `USLT` (`description` = `LYRICSFILE` or sniffed)
2. **Line-synced**
   1. `<basename>.lyricsfile.yml` / `.lyricsfile.yaml` sidecar with `lines` but no `words`
   2. `<basename>.lrc` sidecar
   3. `SYLT` frame
   4. `USLT` frame whose text is LRC
3. **Plain**
   1. `<basename>.lyricsfile.yml` / `.lyricsfile.yaml` sidecar with only `plain`
   2. `USLT` frame with plain text
4. **None**

Practical consequences for AutoDITag-Web:

- A word-synced embedded `USLT` beats `SYLT` and all line-synced/plain tags. You do **not** need to remove or update `SYLT` — the embedded word-synced `USLT` takes precedence.
- However, any `.lyricsfile.yml` sidecar next to the audio file still beats the embedded YAML. If a sidecar exists alongside an embedded frame, the sidecar wins.

## Alternative: `.lyricsfile.yml` sidecar (preferred when sidecars are acceptable)

If AutoDITag-Web can write files next to the audio file, write the same Lyricsfile 1.0 YAML document to:

- `<basename>.lyricsfile.yml` (preferred), or
- `<basename>.lyricsfile.yaml`

in the same directory as the audio file (e.g. `song.mp3` → `song.lyricsfile.yml`). Same document rules apply (UTF-8 without BOM, single document, `version: "1.0"`, valid `lines`/`words`).

The sidecar is the **preferred** route when sidecars are acceptable because it outranks the embedded form and is trivially editable; the embedded `USLT` form is the fallback for single-file distribution.

## Complete example

`USLT` frame: `description = LYRICSFILE`, `language = eng`, text (UTF-8, no BOM) exactly:

```yaml
version: '1.0'
metadata:
  title: 'Song Title'
  artist: 'Artist Name'
  language: 'en'
lines:
  - text: 'A synchronized lyric line'
    start_ms: 12000
    end_ms: 15500
    words:
      - { text: 'A ', start_ms: 12000, end_ms: 12800 }
      - { text: 'synchronized ', start_ms: 12800, end_ms: 14000 }
      - { text: 'lyric ', start_ms: 14000, end_ms: 14800 }
      - { text: 'line', start_ms: 14800, end_ms: 15500 }
```

Expected Danceinterpreter behaviour after resolving this file:

- The track resolves to word-synchronized lyrics (`WordSynchronized`) carrying the line `A synchronized lyric line` at `12000 ms` with per-word timing intact.
- The lyrics appear in the existing 4-line window; the current line advances at each line's `start_ms`.
- With autoscroll ON and a live Traktor position: karaoke two-tone per-word highlight — each word switches to the full emphasis colour as its `start_ms` is reached, driven by the live position.
- With autoscroll OFF (or no live position): manual line stepping only, rendered exactly like line-synced manual mode with no per-word emphasis.
- Expected DI payload (for reference, produced internally by DI from the embedded document):

```json
{
  "type": "wordSynchronized",
  "language": "en",
  "description": "lyricsfile",
  "lines": [
    { "text": "A synchronized lyric line", "startMs": 12000, "endMs": 15500,
      "words": [
        { "text": "A ", "startMs": 12000, "endMs": 12800 },
        { "text": "synchronized ", "startMs": 12800, "endMs": 14000 },
        { "text": "lyric ", "startMs": 14000, "endMs": 14800 },
        { "text": "line", "startMs": 14800, "endMs": 15500 }
      ] }
  ]
}
```

## Producer validation checklist

After writing the tag (and/or sidecar), re-read it and verify:

- [ ] The `USLT` frame's `description` is exactly `LYRICSFILE`.
- [ ] The `USLT` frame's `language` is set (e.g. `eng` or the lyrics' ISO code).
- [ ] The tag text is valid UTF-8 without BOM and contains one single YAML document.
- [ ] The document parses as Lyricsfile 1.0: `version` is the string `"1.0"`.
- [ ] `metadata` present with `title`, `artist`, and `language`.
- [ ] Every line has `text`, non-negative integer `start_ms`, and `words` where word-sync is intended.
- [ ] For every line with `words`, joining all `words[].text` in order equals the line's `text` (including spaces).
- [ ] All word/line timestamps are non-negative integer milliseconds; `end_ms` (optional) is ≥ `start_ms` where present.
- [ ] No duplicate YAML keys, no custom tags, document under 1 MiB.
- [ ] If a `.lyricsfile.yml`/`.yaml` sidecar is also written, it matches the same rules (and remember it takes precedence over the embedded form).
- [ ] Optional end-to-end check: load the MP3 in Danceinterpreter-RS; the lyrics should resolve as word-synchronized (karaoke highlighting with autoscroll ON and live position).
