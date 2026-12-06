import init, { audre, initThreadPool, version, waveform } from "./pkg/audre.js";

let ready = null;

function setup(threads) {
    ready ??= (async () => {
        if (!self.crossOriginIsolated)
            throw new Error("Cross-origin isolation is not enabled.");
        await init();
        await initThreadPool(threads);
    })();
    return ready;
}

function toWav(samples, channels, rate) {
    const dataSize = samples.length * 2;
    const buffer = new ArrayBuffer(44 + dataSize);
    const view = new DataView(buffer);
    const write = (offset, str) => {
        for (let i = 0; i < str.length; i++)
            view.setUint8(offset + i, str.charCodeAt(i));
    };

    write(0, "RIFF");
    view.setUint32(4, 36 + dataSize, true);
    write(8, "WAVE");
    write(12, "fmt ");
    view.setUint32(16, 16, true);
    view.setUint16(20, 1, true);
    view.setUint16(22, channels, true);
    view.setUint32(24, rate, true);
    view.setUint32(28, rate * channels * 2, true);
    view.setUint16(32, channels * 2, true);
    view.setUint16(34, 16, true);
    write(36, "data");
    view.setUint32(40, dataSize, true);

    for (let i = 0; i < samples.length; i++)
        view.setInt16(44 + i * 2, samples[i], true);

    return buffer;
}

async function hasGpu() {
    try {
        if (!navigator.gpu) return false;
        return !!(await navigator.gpu.requestAdapter());
    } catch {
        return false;
    }
}

let lastPost = 0;
let pendingGains = null;

function onProgress(iterations, accuracy, swap_ct, gains) {
    if (gains) pendingGains = gains;

    const now = performance.now();
    if (now - lastPost < 100) return;
    lastPost = now;

    const g = pendingGains;
    pendingGains = null;

    self.postMessage(
        { type: "progress", iterations, accuracy, swap_ct, gains: g },
        g ? [g.buffer] : []
    );
}

self.onmessage = async ({ data }) => {
    try {
        if (data.type === "init") {
            await setup(data.threads);
            const useGpu = await hasGpu();
            self.postMessage({ type: "ready", version: version(), useGpu });
        } else if (data.type === "run") {
            await setup(data.threads);

            const useGpu = await hasGpu();
            const result = await audre(
                new Uint8Array(data.file),
                new Uint8Array(data.target),
                data.fileExt,
                data.targetExt,
                data.chunk,
                data.maxIterations,
                data.percent,
                useGpu,
                (iterations, accuracy, swap_ct, gains) =>
                    self.postMessage(
                        { type: "progress", iterations, accuracy, swap_ct, gains },
                        gains ? [gains.buffer] : []
                    )
            );

            const samples = result.samples;
            const channels = result.channels;
            const rate = result.rate;

            const stats = {
                end: result.end,
                iterations: result.iterations,
                swap_count: result.swap_count,
                too_short: result.too_short,
            };

            result.free();

            const wav = toWav(samples, channels, rate);

            self.postMessage({ type: "done", wav, stats }, [wav]);
        } else if (data.type === "waveform") {
            await setup(data.threads);
            const gains = waveform(new Uint8Array(data.file));
            self.postMessage({ type: "gains", gains }, [gains.buffer]);
        }
    } catch (e) {
        self.postMessage({ type: "error", error: e.stack || String(e) });
    }
};
