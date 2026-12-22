// API de script `insomnia.*` / `pm.*` (sous-ensemble). L'état entre et sort en JSON.
(() => {
  const state = JSON.parse(__state);
  const show = v => {
    if (typeof v === 'string') return v;
    if (v instanceof Error) return `${v.name}: ${v.message}`;
    try { return JSON.stringify(v) ?? String(v); } catch { return String(v); }
  };
  const log = level => (...args) => __log(level, args.map(show).join(' '));
  globalThis.console = { log: log('log'), info: log('info'), debug: log('debug'), warn: log('warn'), error: log('error') };

  // Minuteries : exécutées par ordre d'échéance quand plus aucune promesse n'est en attente.
  let timers = [], timerId = 0;
  const schedule = (fn, ms, args, every) => {
    timers.push({ id: ++timerId, at: Date.now() + (+ms || 0), fn, args, every });
    return timerId;
  };
  globalThis.setTimeout = (fn, ms, ...args) => schedule(fn, ms, args);
  globalThis.setInterval = (fn, ms, ...args) => schedule(fn, ms, args, Math.max(1, +ms || 0));
  globalThis.clearTimeout = globalThis.clearInterval = id => { timers = timers.filter(t => t.id !== id); };
  globalThis.__nextTimer = () => timers.length ? Math.max(0, Math.min(...timers.map(t => t.at)) - Date.now()) : -1;
  globalThis.__fireTimers = () => {
    const now = Date.now();
    const due = timers.filter(t => t.at <= now).sort((a, b) => a.at - b.at || a.id - b.id);
    timers = timers.filter(t => t.at > now);
    for (const t of due) {
      if (t.every) timers.push({ ...t, at: now + t.every });
      t.fn(...t.args);
    }
  };

  globalThis.atob = __atob;
  globalThis.btoa = __btoa;
  globalThis.crypto = {
    getRandomValues(a) {
      const bytes = new Uint8Array(a.buffer, a.byteOffset, a.byteLength);
      bytes.set(__random(bytes.length));
      return a;
    },
  };

  const cache = {};
  let loading; // lodash lit lui-même `_` pendant son chargement
  const loadLib = name => {
    if (!cache[name]) {
      const source = __lib(name);
      if (!source) throw new Error(`require: module « ${name} » non disponible (disponibles : chai, lodash, crypto-js, uuid, moment)`);
      let mod;
      loading = name;
      try { mod = new Function(`${source}; return __mod;`)(); } finally { loading = undefined; }
      cache[name] = mod && mod.__esModule && mod.default ? Object.assign(mod.default, mod) : mod;
    }
    return cache[name];
  };
  globalThis.require = loadLib;
  Object.defineProperty(globalThis, '_', { configurable: true, get: () => loading === 'lodash' ? undefined : loadLib('lodash'), set(value) {
    Object.defineProperty(globalThis, '_', { value, writable: true, configurable: true });
  } });
  Object.defineProperty(globalThis, 'CryptoJS', { get: () => loadLib('crypto-js') });

  class Environment {
    constructor(name, data) { this._name = name; this._map = new Map(Object.entries(data || {})); }
    get name() { return this._name; }
    has(k) { return this._map.has(k); }
    get(k) { return this._map.get(k); }
    set(k, v) {
      if (Number.isNaN(v)) return console.warn(`Variable "${k}" has a NaN value`);
      this._map.set(k, v);
    }
    unset(k) { this._map.delete(k); }
    clear() { this._map.clear(); }
    toObject() { return Object.fromEntries(this._map); }
    toJSON() { return this.toObject(); }
    replaceIn(t) { return __render(String(t), JSON.stringify(this.toObject())); }
  }

  const base = new Environment(state.base.name, state.base.data);
  const environment = state.environment ? new Environment(state.environment.name, state.environment.data) : base;
  const folders = state.folders.map(f => ({ id: f.id, name: f.name, environment: new Environment(f.name, f.environment) }));
  const locals = new Environment('variables', state.locals);
  const globals = new Environment('globals', {});
  const scopes = () => [globals, base, environment, ...folders.map(f => f.environment), locals]; // priorité croissante
  const variables = {
    has: k => scopes().some(s => s.has(k)),
    get: k => scopes().reverse().find(s => s.has(k))?.get(k),
    set: (k, v) => locals.set(k, v),
    unset: k => locals.unset(k),
    toObject: () => Object.assign({}, ...scopes().map(s => s.toObject())),
    replaceIn: t => __render(String(t), JSON.stringify(variables.toObject())),
  };

  const findFolder = test => label => {
    const f = folders.find(x => test(x, label));
    if (!f) throw new Error(`Folder "${label}" not found`);
    return f;
  };
  const parentFolders = {
    get: findFolder((f, l) => f.name === l || f.id === l),
    getById: findFolder((f, l) => f.id === l),
    getByName: findFolder((f, l) => f.name === l),
    findValue: k => [...folders].reverse().find(f => f.environment.has(k))?.environment.get(k),
  };

  // Listes clé/valeur (en-têtes, paramètres).
  class List {
    constructor(items, ignoreCase) {
      this._same = ignoreCase ? (a, b) => String(a).toLowerCase() === String(b).toLowerCase() : (a, b) => a === b;
      this._items = (items || []).map(i => this._item(i));
    }
    _item(i) {
      if (typeof i === 'string') {
        const m = i.match(/^([^:=]*)[:=]\s*(.*)$/s) || [i, i, ''];
        return { key: m[1].trim(), value: m[2], disabled: false };
      }
      return { key: String(i.key ?? i.name ?? ''), value: String(i.value ?? ''), disabled: !!i.disabled };
    }
    all() { return this._items; }
    count() { return this._items.length; }
    one(k) { return this._items.findLast(i => this._same(i.key, k)); }
    get(k) { return this.one(k)?.value; }
    has(k, v) { return this._items.some(i => this._same(i.key, k) && (v === undefined || i.value === v)); }
    add(i) { this._items.push(this._item(i)); }
    append(i) { this.add(i); }
    upsert(i) { const n = this._item(i), old = this.one(n.key); old ? Object.assign(old, n) : this._items.push(n); }
    remove(k) {
      const match = typeof k === 'function' ? k : i => this._same(i.key, typeof k === 'object' ? k.key : k);
      this._items = this._items.filter(i => !match(i));
    }
    clear() { this._items = []; }
    each(f) { this._items.forEach(f); }
    map(f) { return this._items.map(f); }
    find(f) { return this._items.find(f); }
    filter(f) { return this._items.filter(f); }
    toObject() { return Object.fromEntries(this._items.filter(i => !i.disabled).map(i => [i.key, i.value])); }
    toJSON() { return this._items; }
    [Symbol.iterator]() { return this._items[Symbol.iterator](); }
  }

  class Url {
    constructor(raw, query) { this.raw = String(raw); this.query = new List(query); }
    addQueryParams(p) {
      if (typeof p === 'string') p = p.replace(/^\?/, '').split('&').filter(Boolean);
      p.forEach(i => this.query.add(i));
    }
    removeQueryParams(p) { [].concat(p).forEach(k => this.query.remove(k)); }
    getQueryString() {
      return this.query.filter(i => !i.disabled).map(i => `${encodeURIComponent(i.key)}=${encodeURIComponent(i.value)}`).join('&');
    }
    _parts() { return this.raw.match(/^(?:[a-z][\w+.-]*:\/\/)?([^/?#]*)([^?#]*)/i) || ['', '', '']; }
    getHost() { return this._parts()[1].replace(/^.*@/, '').replace(/:\d+$/, ''); }
    getPath() { return this._parts()[2] || '/'; }
    update(u) { this.raw = String(u); this.query.clear(); }
    toString() {
      const q = this.getQueryString();
      return q ? this.raw + (this.raw.includes('?') ? '&' : '?') + q : this.raw;
    }
    toJSON() { return this.toString(); }
  }

  class Body {
    constructor(b) { this.update(b); }
    update(b) {
      if (typeof b === 'string') b = { mode: 'raw', raw: b };
      this.mode = b?.mode;
      this.raw = b?.raw;
      this.urlencoded = b?.urlencoded === undefined ? undefined : new List(typeof b.urlencoded === 'string' ? b.urlencoded.split('&') : b.urlencoded);
      this.formdata = b?.formdata;
    }
    toString() { return this.mode === 'urlencoded' ? new Url('', this.urlencoded.all()).getQueryString() : String(this.raw ?? ''); }
  }

  const authFrom = a => {
    const list = Object.fromEntries((Array.isArray(a[a.type]) ? a[a.type] : Object.entries(a[a.type] || {}).map(([key, value]) => ({ key, value }))).map(i => [i.key, i.value]));
    if (a.type === 'noauth') return { type: 'none' };
    if (a.type === 'bearer') return { type: 'bearer', token: list.token ?? '' };
    if (a.type === 'basic') return { type: 'basic', username: list.username ?? '', password: list.password ?? '' };
    throw new Error(`auth « ${a.type} » non pris en charge dans les scripts`);
  };

  const makeRequest = r => {
    let url = new Url(r.url, r.params), body = new Body(r.body), auth = r.auth;
    return {
      name: r.name, id: r.id, method: r.method, headers: new List(r.headers, true),
      get url() { return url; }, set url(v) { url = v instanceof Url ? v : new Url(v); },
      get body() { return body; }, set body(v) { body = v instanceof Body ? v : new Body(v); },
      get auth() { return { type: auth?.type, update: a => { auth = authFrom(a); } }; },
      set auth(a) { auth = authFrom(a); },
      addHeader(h) { this.headers.add(h); },
      upsertHeader(h) { this.headers.upsert(h); },
      removeHeader(k) { this.headers.remove(k); },
      getHeaders() { return this.headers.toObject(); },
      addQueryParams(p) { url.addQueryParams(p); },
      _export() {
        return {
          method: String(this.method), url: url.raw, params: url.query.all(), headers: this.headers.all(), auth,
          body: { mode: body.mode, raw: body.raw === undefined ? undefined : typeof body.raw === 'string' ? body.raw : JSON.stringify(body.raw), urlencoded: body.urlencoded?.all() },
        };
      },
    };
  };
  const request = makeRequest(state.request);

  const chai = () => loadLib('chai');
  const makeResponse = r => {
    const headers = new List(r.headers, true);
    const parsed = () => { try { return JSON.parse(r.body); } catch { return undefined; } };
    const assertion = negate => {
      const check = (ok, message, actual, expected) => {
        if (!!ok === negate) throw new (chai().AssertionError)(`expected response ${negate ? 'not ' : ''}${message}`, { actual, expected });
      };
      const be = {
        get ok() { return check(r.code === 200, 'to be ok', r.code, 200); },
        get success() { return check(r.code >= 200 && r.code < 300, 'to be success', r.code, '2xx'); },
        get error() { return check(r.code >= 400, 'to be an error', r.code, '4xx/5xx'); },
        get clientError() { return check(r.code >= 400 && r.code < 500, 'to be a client error', r.code, '4xx'); },
        get serverError() { return check(r.code >= 500, 'to be a server error', r.code, '5xx'); },
        get json() { return check(typeof parsed() === 'object', 'to be JSON'); },
        get withBody() { return check(r.body !== '', 'to have a body'); },
      };
      const have = {
        status: s => check(typeof s === 'number' ? r.code === s : r.status === s, `to have status ${s} but got ${r.code}`, r.code, s),
        header: (k, v) => check(headers.has(k, v), `to have header '${k}'`, headers.get(k), v),
        body: b => check(b === undefined ? r.body !== '' : r.body === b, 'to have the given body', r.body, b),
        jsonBody: path => check(path === undefined ? typeof parsed() === 'object' : loadLib('lodash').has(parsed(), path), `to have JSON property '${path}'`),
      };
      return { be, have };
    };
    return {
      code: r.code, status: r.status, responseTime: r.time, responseSize: r.size, headers, body: r.body,
      cookies: { get: k => cookies(headers)[k], has: k => k in cookies(headers), toObject: () => cookies(headers) },
      text: () => r.body,
      json(reviver) { try { return JSON.parse(r.body, reviver); } catch (e) { throw new Error(`json: failed to parse: ${e}`); } },
      reason: () => r.status,
      size: () => ({ body: r.size }),
      to: Object.assign(assertion(false), { not: assertion(true) }),
    };
  };
  const cookies = headers => Object.fromEntries(headers.filter(h => h.key.toLowerCase() === 'set-cookie').map(h => {
    const pair = h.value.split(';')[0], i = pair.indexOf('=');
    return [pair.slice(0, i).trim(), pair.slice(i + 1).trim()];
  }));
  const response = state.response ? makeResponse(state.response) : undefined;

  const results = [], pending = [];
  const test = (name, fn) => {
    const result = { name, status: 'pending' }; // garde l'ordre de déclaration
    results.push(result);
    const run = (async () => {
      try { await fn(); result.status = 'passed'; }
      catch (e) { result.status = 'failed'; result.error = e?.message ?? String(e); }
    })();
    pending.push(run);
    return run;
  };
  test.skip = name => { results.push({ name, status: 'skipped' }); };

  const execution = {
    skip: false, next: undefined,
    skipRequest() { this.skip = true; },
    setNextRequest(n) { this.next = n; console.warn("setNextRequest n'a pas d'effet hors du runner"); },
    location: state.location,
  };

  const sendRequest = (target, cb) => {
    const promise = new Promise((resolve, reject) => {
      const t = typeof target === 'string' ? { url: target } : target;
      const list = h => Array.isArray(h) ? h : h instanceof List ? h.all() : Object.entries(h || {}).map(([key, value]) => ({ key, value }));
      const plain = t._export ? t._export() : makeRequest({ url: t.url, params: [], method: t.method || 'GET', headers: list(t.header ?? t.headers), body: t.body, auth: t.auth && authFrom(t.auth) })._export();
      const out = JSON.parse(__send(JSON.stringify(plain)));
      out.error ? reject(new Error(out.error)) : resolve(makeResponse(out));
    });
    if (!cb) return promise;
    const handled = promise.then(r => cb(null, r), e => cb(e));
    pending.push(handled);
    return handled;
  };

  const api = {
    environment, baseEnvironment: base, collectionVariables: base, globals, baseGlobals: globals, variables,
    iterationData: new Environment('iterationData', {}), parentFolders, request, response, execution, test, sendRequest,
    cookies: { get: k => response?.cookies.get(k), has: k => !!response?.cookies.has(k), toObject: () => response?.cookies.toObject() ?? {} },
    info: { eventName: state.response ? 'test' : 'prerequest', iteration: 1, iterationCount: 1, requestName: state.request.name, requestId: state.request.id },
    get expect() { return chai().expect; },
  };
  globalThis.insomnia = globalThis.pm = globalThis.$ = api;

  globalThis.__outcome = null;
  globalThis.__run = async main => {
    let error = null;
    try { await main(); } catch (e) { error = e?.message ?? String(e); }
    for (let i = 0; i < pending.length; i++) { try { await pending[i]; } catch (e) { error ??= e?.message ?? String(e); } }
    globalThis.__outcome = JSON.stringify({
      error, results, skip: execution.skip, base: base.toObject(),
      environment: environment === base ? null : environment.toObject(),
      folders: folders.map(f => f.environment.toObject()), locals: locals.toObject(), request: request._export(),
    });
  };
})();
