// prelude.js runs in every fresh sandbox before the script. It takes the
// host functions registered into this closure, removes them and everything
// else that reaches outside the sandbox from the global object, and leaves the
// script `tools` and `console`.
"use strict";
(function (g) {
  const hostCall = g.__vesper_call;
  const hostWait = g.__vesper_wait;
  const hostLog = g.__vesper_log;
  const toolNames = JSON.parse(g.__vesper_tools);

  // eval and the Function constructors are disabled so a script can't
  // dynamically assemble code at run time.
  const refuse = function () {
    throw new TypeError("run_script can't generate code at run time");
  };
  for (const f of [function () {}, async function () {}, function* () {}, async function* () {}]) {
    Object.defineProperty(Object.getPrototypeOf(f), "constructor", {
      value: refuse,
      writable: false,
      configurable: false,
    });
  }
  for (const name of [
    "__vesper_call",
    "__vesper_wait",
    "__vesper_log",
    "__vesper_tools",
    "std",
    "os",
    "bjson",
    "print",
    "navigator",
    "scriptArgs",
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "eval",
    "Function",
  ]) {
    delete g[name];
  }

  const show = (v) => {
    if (typeof v === "string") return v;
    try {
      const s = JSON.stringify(v);
      return s === undefined ? String(v) : s;
    } catch {
      return String(v);
    }
  };
  const log = (...args) => hostLog(args.map(show).join(" "));
  g.console = Object.freeze({ log, info: log, warn: log, error: log, debug: log });

  const pending = new Map();
  const call = (name) => (args) => {
    if (args === undefined) args = {};
    if (args === null || typeof args !== "object" || Array.isArray(args)) {
      return Promise.reject(new TypeError(`tools.${name} takes one object argument`));
    }
    let id;
    try {
      id = hostCall(name, JSON.stringify(args));
    } catch (e) {
      return Promise.reject(e);
    }
    return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
  };
  const bound = Object.create(null);
  for (const name of toolNames) bound[name] = call(name);
  Object.freeze(bound);
  g.tools = new Proxy(bound, {
    get(target, name) {
      if (typeof name !== "string" || name === "then" || name === "toJSON") return undefined;
      return name in target ? target[name] : call(name);
    },
  });

  // The driver settles tool promises from the host. Each lap of `await null`
  // requeues it behind every job already queued, so promise chains a result
  // started (and the calls they start) run before it blocks on the host.
  const SETTLE_LAPS = 8;
  const IDLE_LAPS = 100000;
  let started = false;
  Object.defineProperty(g, "__vesper_run", {
    value: async function (main) {
      if (started) throw new TypeError("__vesper_run is internal to run_script");
      started = true;
      let done = false,
        failed = false,
        value,
        error;
      main().then(
        (v) => {
          done = true;
          value = v;
        },
        (e) => {
          done = true;
          failed = true;
          error = e;
        }
      );
      let idle = 0;
      while (!done) {
        for (let i = 0; i < SETTLE_LAPS && !done; i++) await null;
        if (done) break;
        if (pending.size === 0) {
          idle += SETTLE_LAPS;
          if (idle > IDLE_LAPS) {
            throw new Error("the script is awaiting something no tool call will settle");
          }
          continue;
        }
        idle = 0;
        for (const r of JSON.parse(hostWait())) {
          const p = pending.get(r.id);
          pending.delete(r.id);
          if (r.ok) p.resolve(r.value);
          else p.reject(new Error(r.error));
        }
      }
      if (failed) throw error;
      let out;
      try {
        out = JSON.stringify(value);
      } catch (e) {
        throw new TypeError("the script's return value isn't JSON-serializable: " + e.message);
      }
      return out === undefined ? "null" : out;
    },
  });
})(globalThis);
