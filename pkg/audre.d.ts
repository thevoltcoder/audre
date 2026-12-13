/* tslint:disable */
/* eslint-disable */

export class AudreOutput {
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

export function audre(file: Uint8Array | number[], target: Uint8Array | number[], file_ext: string | null | undefined, target_ext: string | null | undefined, chunk: number, max_iterations: bigint, percent: number, use_gpu: boolean, progress?: Function | null): Promise<AudreOutput>;

export function initThreadPool(num_threads: number): Promise<any>;

export function set_bytes(bytes: Uint8Array | number[]): void;

export function set_dark_mode(on: boolean): void;

export function set_gains(gains: Uint8Array | number[]): void;

export function set_move(order: Uint32Array | number[], gains: Uint8Array | number[]): void;

export function start(): void;

export function start_window(): void;

export function swap_duration(): number;

export function version(): string;

export function waveform(bytes: Uint8Array | number[]): Uint8Array;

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
    readonly __wbg_audreoutput_free: (a: number, b: number) => void;
    readonly __wbg_wbg_rayon_poolbuilder_free: (a: number, b: number) => void;
    readonly audre: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: bigint, k: number, l: number, m: number) => any;
    readonly audreoutput_channels: (a: number) => number;
    readonly audreoutput_end: (a: number) => number;
    readonly audreoutput_iterations: (a: number) => number;
    readonly audreoutput_order: (a: number, b: number) => void;
    readonly audreoutput_rate: (a: number) => number;
    readonly audreoutput_samples: (a: number, b: number) => void;
    readonly audreoutput_start: (a: number) => number;
    readonly audreoutput_swap_count: (a: number) => number;
    readonly audreoutput_swaps: (a: number, b: number) => void;
    readonly audreoutput_too_short: (a: number) => number;
    readonly initThreadPool: (a: number) => any;
    readonly set_bytes: (a: number, b: number, c: number) => void;
    readonly set_dark_mode: (a: number, b: number) => void;
    readonly set_gains: (a: number, b: number, c: number) => void;
    readonly set_move: (a: number, b: number, c: number, d: number, e: number) => void;
    readonly start: () => void;
    readonly start_window: (a: number) => void;
    readonly swap_duration: () => number;
    readonly version: (a: number) => void;
    readonly waveform: (a: number, b: number, c: number) => void;
    readonly wbg_rayon_poolbuilder_build: (a: number) => void;
    readonly wbg_rayon_poolbuilder_mainJS: (a: number) => any;
    readonly wbg_rayon_poolbuilder_numThreads: (a: number) => number;
    readonly wbg_rayon_poolbuilder_receiver: (a: number) => number;
    readonly wbg_rayon_start_worker: (a: number) => void;
    readonly __wasm_bindgen_func_elem_1611: (a: number, b: number, c: any, d: any) => void;
    readonly __wasm_bindgen_func_elem_2061: (a: number, b: number, c: number, d: any) => void;
    readonly __wasm_bindgen_func_elem_2061_40: (a: number, b: number, c: number, d: any) => void;
    readonly __wasm_bindgen_func_elem_2061_41: (a: number, b: number, c: number, d: any) => void;
    readonly __wasm_bindgen_func_elem_6859: (a: number, b: number, c: number, d: any) => void;
    readonly __wasm_bindgen_func_elem_6862: (a: number, b: number, c: any, d: any) => void;
    readonly __wasm_bindgen_func_elem_1609: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_1609_32: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_1609_33: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_1609_34: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_1609_36: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_1609_37: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_1609_38: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_1609_39: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_2063: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_6861: (a: number, b: number, c: any) => void;
    readonly __wasm_bindgen_func_elem_1608: (a: number, b: number) => void;
    readonly memory: WebAssembly.Memory;
    readonly __wbindgen_export: (a: number, b: number) => number;
    readonly __wbindgen_export2: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_export3: (a: number, b: number, c: number) => void;
    readonly __wbindgen_export4: () => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __wbindgen_export5: (a: number) => void;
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
