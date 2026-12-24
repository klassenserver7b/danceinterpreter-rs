import {$} from "bun";
import {parseArgs} from "util";
import {type IAudioMetadata, LyricsContentType, parseWebStream, TimestampFormat} from "music-metadata";
import {exit} from "process";
import Bonjour from 'bonjour-service'


const bonjour = new Bonjour();

// @ts-ignore
const {
    values: {providedEndpoint, pathTranslator}
} = parseArgs({
    args: Bun.argv,
    options: {
        providedEndpoint: {
            type: "string",
            short: "e"
        },
        pathTranslator: {
            type: "string",
            short: "t",
            default: ""
        }
    },
    allowPositionals: true,
    strict: true
});

function discoverMdnsServices(): Promise<string[]> {
    return new Promise((res, rej) => {
        console.log("No endpoint provided, discovering via mDNS...");

        const browser = bonjour.find({type: "http", protocol: "tcp"}, service => {
            if (service.name !== "traktor-di-webserver") {
                return;
            }
            if (service.addresses == null) {
                return;
            }
            const servers = service.addresses.map(address => address.concat(":", String(service.port)));
            clearInterval(interval);

            browser.stop();
            res(servers);
        });

        let interval = setInterval(() => {
            browser.update();
        }, 5000);
    });
}

async function getEndpoints(): Promise<string[]> {
    if (providedEndpoint) {
        console.log(`Using provided endpoint: ${providedEndpoint}`);
        return [providedEndpoint];
    }

    try {
        const discovered = await discoverMdnsServices();
        console.log(`Discovered services at: ${discovered}`);
        return discovered;
    } catch (error: any) {
        console.error(error.message);
        exit(1);
    }
}

async function translatePath(path: string): Promise<string> {
    if (!pathTranslator) return path;

    return await $`${pathTranslator} ${path}`.nothrow().quiet().text();
}

async function getMetadata(path: string): Promise<IAudioMetadata | null> {
    const file = Bun.file(await translatePath(path));

    if (!(await file.exists())) {
        console.log(`Error: Translated file "${await translatePath(path)}" for ${path} does not exist`);
        return null;
    }

    try {
        return await parseWebStream(file.stream());
    } catch (error) {
        console.log(`Error: Failed to parse ${path}: ${error}`);
        return null;
    }
}

function getCoverFrom(metadata: IAudioMetadata): Uint8Array | null {
    const picture = metadata.common.picture?.reduce((acc, val) => {
        if (!acc) return val;
        if (acc.data.length < val.data.length) return val;
        return acc;
    });

    if (!picture) {
        return null;
    }

    return picture.data;
}

type LyricsPayload =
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
};

function getLyricsFrom(metadata: IAudioMetadata): LyricsPayload | null {
    const entries = metadata.common.lyrics;
    if (!entries?.length) return null;

    // Prefer synchronized lyrics (SYLT) over plain text (USLT)
    const synchronized = entries.find(entry => entry.syncText?.some(part => typeof part.timestamp === "number"));
    if (synchronized) {
        return {
            type: "synchronized",
            language: synchronized.language ?? "",
            timestampFormat: synchronized.timeStampFormat ?? TimestampFormat.milliseconds,
            contentType: synchronized.contentType ?? LyricsContentType.lyrics,
            description: synchronized.descriptor ?? "",
            content: synchronized.syncText
                .filter((part): part is { text: string; timestamp: number } => typeof part.timestamp === "number")
                .map((part): [number, string] => [part.timestamp, part.text])
        };
    }

    const unsynchronized = entries.find(entry => entry.text?.length);
    if (!unsynchronized?.text) return null;

    return {
        type: "unsynchronized",
        language: unsynchronized.language ?? "",
        description: unsynchronized.descriptor ?? "",
        text: unsynchronized.text
    };
}

function startProxyServer(endpoint: string) {
    return Bun.serve({
        port: 8080,
        hostname: "localhost",
        fetch(req) {
            let url = URL.parse(req.url);

            if (!url) {
                return new Response("Bro i actually don't know what you did, but you seriously fucked up!", {
                    status: 418
                });
            }

            url.host = endpoint;
            let newReq = new Request(url.toString(), req);
            return fetch(newReq);
        }
    });
}

while (true) {
    // Get the endpoint (either provided or discovered)
    let endpoints = await getEndpoints();
    endpoints = endpoints.filter(e => URL.canParse(`http://${e}/cover`));

    if (endpoints.length === 0) {
        console.log("Could not parse configured endpoint url");
        exit(1);
    }

    for (let endpoint of endpoints) {
        console.log(`Connecting to ${endpoint}`);

        const ws = new WebSocket(`ws://${endpoint}/cover`);
        let connected = false;

        let server!: Bun.Server<any> | null;

        ws.addEventListener("open", () => {
            connected = true;
            console.log(`Successfully connected to ${endpoint}`);
            server = startProxyServer(endpoint);
        });

        ws.addEventListener("message", async msg => {
            if (!msg.data || typeof msg.data !== "string") return;

            const path = msg.data;
            console.log(`Loading metadata for ${path}`);

            const metadata = await getMetadata(path);
            if (!metadata) {
                console.log(`Loading of ${path} failed`);
                return;
            }

            const coverData = getCoverFrom(metadata);
            if (coverData) {
                const url = URL.parse(`http://${endpoint}/cover`)!;
                url.searchParams.set("path", path);

                await fetch(url, {
                    method: "POST",
                    body: coverData
                });
            } else {
                console.log(`No cover found for ${path}`);
            }

            const lyrics = getLyricsFrom(metadata);
            if (lyrics) {
                const url = URL.parse(`http://${endpoint}/lyrics`)!;
                url.searchParams.set("path", path);

                await fetch(url, {
                    method: "POST",
                    headers: {"Content-Type": "application/json"},
                    body: JSON.stringify(lyrics)
                });
            } else {
                console.log(`No lyrics found for ${path}`);
            }
        });

        await new Promise(resolve => ws.addEventListener("close", resolve));
        console.log(`Cancelled connection to ${endpoint}`);

        server?.stop();

        if (connected) break;
    }

    console.log("Connection failed, retrying in 30s");
    await Bun.sleep(30 * 1000);
}
