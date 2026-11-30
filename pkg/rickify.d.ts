/* tslint:disable */
/* eslint-disable */

export class RickifyOutput {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    readonly channels: number;
    readonly end: number;
    readonly iterations: number;
    readonly order: Uint32Array;
    readonly rate: number;
    readonly samples: Int16Array;
    readonly start: number;
    readonly swap_count: number;
    readonly swaps: Uint32Array;
    readonly too_short: boolean;
}

export function initThreadPool(num_threads: number): Promise<any>;

export function rickify(file: Uint8Array | number[], target: Uint8Array | number[], file_ext: string | null | undefined, target_ext: string | null | undefined, chunk: number, max_iterations: bigint, percent: number, use_gpu: boolean, progress?: Function | null): Promise<RickifyOutput>;

export function version(): string;

export class wbg_rayon_PoolBuilder {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    build(): void;
    mainJS(): string;
    numThreads(): number;
    receiver(): number;
}

export function wbg_rayon_start_worker(receiver: number): void;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly __wbg_rickifyoutput_free: (a: number, b: number) => void;
    readonly __wbg_wbg_rayon_poolbuilder_free: (a: number, b: number) => void;
    readonly initThreadPool: (a: number) => any;
    readonly rickify: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: bigint, k: number, l: number, m: number) => any;
    readonly rickifyoutput_channels: (a: number) => number;
    readonly rickifyoutput_end: (a: number) => number;
    readonly rickifyoutput_iterations: (a: number) => number;
    readonly rickifyoutput_order: (a: number, b: number) => void;
    readonly rickifyoutput_rate: (a: number) => number;
    readonly rickifyoutput_samples: (a: number, b: number) => void;
    readonly rickifyoutput_start: (a: number) => number;
    readonly rickifyoutput_swap_count: (a: number) => number;
    readonly rickifyoutput_swaps: (a: number, b: number) => void;
    readonly rickifyoutput_too_short: (a: number) => number;
    readonly version: (a: number) => void;
    readonly wbg_rayon_poolbuilder_build: (a: number) => void;
    readonly wbg_rayon_poolbuilder_mainJS: (a: number) => any;
    readonly wbg_rayon_poolbuilder_numThreads: (a: number) => number;
    readonly wbg_rayon_poolbuilder_receiver: (a: number) => number;
    readonly wbg_rayon_start_worker: (a: number) => void;
    readonly __wasm_bindgen_func_elem_5116: (a: number, b: number, c: number, d: any) => void;
    readonly __wasm_bindgen_func_elem_5119: (a: number, b: number, c: any, d: any) => void;
    readonly __wasm_bindgen_func_elem_805: (a: number, b: number, c: number, d: any) => void;
    readonly __wasm_bindgen_func_elem_805_23: (a: number, b: number, c: number, d: any) => void;
    readonly __wasm_bindgen_func_elem_805_24: (a: number, b: number, c: number, d: any) => void;
    readonly __wasm_bindgen_func_elem_5118: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_807: (a: number, b: number, c: any) => void;
    readonly memory: WebAssembly.Memory;
    readonly __wbindgen_export: (a: number, b: number) => number;
    readonly __wbindgen_export2: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_export3: (a: number, b: number, c: number) => void;
    readonly __wbindgen_export4: (a: number) => void;
    readonly __wbindgen_export5: () => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __wbindgen_export6: (a: number, b: number) => void;
    readonly __wbindgen_add_to_stack_pointer: (a: number) => number;
    readonly __wbindgen_export7: (a: number) => void;
    readonly __wbindgen_thread_destroy: (a?: number, b?: number, c?: number) => void;
    readonly __wbindgen_start: (a: number) => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput, memory?: WebAssembly.Memory, thread_stack_size?: number }} module - Passing `SyncInitInput` directly is deprecated.
 * @param {WebAssembly.Memory} memory - Deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput, memory?: WebAssembly.Memory, thread_stack_size?: number } | SyncInitInput, memory?: WebAssembly.Memory): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput>, memory?: WebAssembly.Memory, thread_stack_size?: number }} module_or_path - Passing `InitInput` directly is deprecated.
 * @param {WebAssembly.Memory} memory - Deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput>, memory?: WebAssembly.Memory, thread_stack_size?: number } | InitInput | Promise<InitInput>, memory?: WebAssembly.Memory): Promise<InitOutput>;
