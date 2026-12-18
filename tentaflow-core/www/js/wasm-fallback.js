// =============================================================================
// File: wasm-fallback.js - start a wasm-bindgen module, or its plain-JS twin
// =============================================================================
// iOS Lockdown Mode removes the WebAssembly global from every WKWebView, and
// an app cannot opt out without Apple's browser entitlement. build.rs therefore
// compiles each browser module a second time with wasm2js (`<name>_asm.js`,
// slower but pure JavaScript). The wasm-bindgen glue is generated and must not
// be edited, so the twin is presented to it as a minimal WebAssembly object for
// the duration of init.

// wasm2js lowers every i64 to an i32 pair on both sides of the module
// boundary: a parameter becomes (low, high), and a result is the low word with
// the high word passed through env.setTempRet0 (an export's) or read back from
// env.getTempRet0 (an import's). The glue speaks BigInt both ways, so this
// adapter converts at the boundary, as the engine does for a real module.
// build.rs reads the signatures from the .wasm: `i64Results` names the
// exports returning an i64, `i64Imports` the imports whose signature has one.

// The signed reading, as a native module hands an i64 to JavaScript; the glue
// applies BigInt.asUintN itself where Rust meant u64.
function joinI64(low, high) {
  return BigInt.asIntN(64, (BigInt(high | 0) << 32n) | BigInt(low >>> 0));
}

function lowWord(value) {
  return Number(BigInt.asIntN(32, value));
}

function highWord(value) {
  return Number(BigInt.asIntN(32, value >> 32n));
}

// The glue's import object with every i64-carrying import taking the lowered
// pairs the module passes and lowering an i64 it returns.
function liftImports(imports, i64Imports, setHigh) {
  const lifted = { ...imports };
  for (const { module, name, params, result } of i64Imports) {
    const fn = imports[module]?.[name];
    if (typeof fn !== 'function') continue;
    if (lifted[module] === imports[module]) lifted[module] = { ...imports[module] };
    lifted[module][name] = (...lowered) => {
      const args = [];
      let at = 0;
      for (const type of params) {
        if (type === 'i64') {
          args.push(joinI64(lowered[at], lowered[at + 1]));
          at += 2;
        } else {
          args.push(lowered[at]);
          at += 1;
        }
      }
      const value = fn(...args);
      if (result !== 'i64') return value;
      const big = BigInt.asIntN(64, BigInt(value));
      setHigh(highWord(big));
      return lowWord(big);
    };
  }
  return lifted;
}

function instantiateTwin(asmFunc, i64Results, i64Imports, imports) {
  let exportHigh = 0;
  let importHigh = 0;
  const lifted = liftImports(imports, i64Imports, (high) => { importHigh = high; });
  // A module may import its own functions from `env` too; the two helpers
  // join them, they do not replace them.
  const raw = asmFunc({
    ...lifted,
    env: {
      ...lifted.env,
      setTempRet0(v) { exportHigh = v | 0; },
      getTempRet0() { return importHigh; },
    },
  });
  const returnsI64 = new Set(i64Results);
  const exports = {};
  for (const [name, value] of Object.entries(raw)) {
    if (typeof value !== 'function') {
      exports[name] = value;
      continue;
    }
    exports[name] = (...args) => {
      const lowered = [];
      for (const arg of args) {
        if (typeof arg === 'bigint') lowered.push(lowWord(arg), highWord(arg));
        else lowered.push(arg);
      }
      const result = value(...lowered);
      if (!returnsI64.has(name)) return result;
      return joinI64(result, exportHigh);
    };
  }
  return { exports };
}

async function initFromTwin(init, twinUrl) {
  const { asmFunc, i64Results, i64Imports } = await import(String(twinUrl));
  const original = globalThis.WebAssembly;
  class Instance {
    constructor(_module, imports) {
      this.exports = instantiateTwin(asmFunc, i64Results, i64Imports, imports).exports;
    }
  }
  globalThis.WebAssembly = {
    Module: class Module {},
    Instance,
    instantiate: async (_bytes, imports) => new Instance(null, imports),
  };
  try {
    // The glue never fetches anything when handed bytes; an empty buffer keeps
    // it from downloading a .wasm this path does not use.
    return await init({ module_or_path: new Uint8Array(0) });
  } finally {
    if (original === undefined) delete globalThis.WebAssembly;
    else globalThis.WebAssembly = original;
  }
}

/**
 * Runs a wasm-bindgen `init` natively when WebAssembly works, otherwise through
 * the wasm2js twin at `twinUrl`.
 *
 * @param {(arg?: object) => Promise<unknown>} init  default export of the glue
 * @param {string | URL} twinUrl  `<name>_asm.js` generated beside the glue
 */
export async function initWithFallback(init, twinUrl) {
  if (typeof WebAssembly === 'object') {
    try {
      return await init();
    } catch (err) {
      console.warn('WebAssembly init failed, falling back to the JS build:', err);
    }
  }
  return initFromTwin(init, twinUrl);
}
