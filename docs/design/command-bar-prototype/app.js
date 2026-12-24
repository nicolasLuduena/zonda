{
const { html, render, useState, useRef, useLayoutEffect } = htmPreact;
const $ = s => document.querySelector(s), clone = x => structuredClone(x), cx = (...a) => a.filter(Boolean).join(' ');
const ago = ['Reel rough cut with captions', 'Showcase ready'];


const early = clone(DOC); early[0].pages[0].layers[2].text = 'Make it once. Ship it everywhere.'; early[0].pages[0].layers[4].color = WHITE; early[1].pages[0].layers[2].text = 'Zonda';
const S = {
  start: false, v: { doc: clone(DOC), d: 0, p: 0, sel: null, safe: false }, pv: null, pvl: null,
  hist: [{ label: ago[0], when: 'Yesterday', doc: early }, { label: ago[1], when: 'Today', doc: clone(DOC) }], at: 1,
  open: false, q: '', ix: 0, scope: null, hover: null, t: 2.2, ht: null, play: false, tab: 'Chat', back: 'Chat', was: null, th: 0, list: false, focus: null, side: 'Project', skills: false, skill: null, scope2: 'This project', threads: [], exp: false, pick: { 0: 1, 1: 1, 2: 1 },
  ais: null, agent: null, sim: 'ready', link: null, queue: [], skip: false, choose: false, other: false, aim: false, text: '', kits: clone(KITS), newkit: false, toast: null, ren: null, nam: null, guide: false, edit: null,
};
// Named by the account people have. Each runs on an ACP agent Zonda installs: Claude Code, Codex, Gemini CLI, OpenCode.
const AIS = [['claude', 'Claude', 'Your Claude account'], ['codex', 'ChatGPT', 'Your ChatGPT account'], ['gemini', 'Gemini', 'Your Google account'], ['opencode', 'OpenCode', 'Free models, no account needed']];
const SIMS = { ready: ['claude', { claude: 'ready', codex: 'out', gemini: 'absent', opencode: 'absent' }], none: [null, { claude: 'absent', codex: 'absent', gemini: 'absent', opencode: 'absent' }], out: ['claude', { claude: 'out', codex: 'absent', gemini: 'absent', opencode: 'absent' }] };
[S.agent, S.ais] = clone(SIMS.ready);
const aiName = id => AIS.find(a => a[0] === id)?.[1], ready = () => S.ais[S.agent] === 'ready', who = () => ready() ? aiName(S.agent) : 'your AI';
const set = o => { Object.assign(S, o); draw(); };
// Conversations are what .zonda/chats holds today: threads, their messages, and each turn's steps.
const mid = clone(early); mid[0].pages[0].layers[2].text = 'One Project. Every format.'; const mid2 = clone(mid); mid2[0].pages[0].layers[4].color = ORANGE;
S.threads = [
  { name: 'Launch week', when: 'Today', msgs: [
    { day: 'Yesterday', at: '16:42', q: 'The cover headline is too long, can you tighten it?', a: 'I changed “Make it once. Ship it everywhere.” to “One Project. Every format.” It now fits on two lines.', steps: ['Read Launch Carousel', 'Changed Headline', 'Checked it fits the page'], before: early, after: mid },
    { day: 'Today', at: '09:12', q: 'Make the swipe cue stand out more', a: 'The swipe cue is now in your brand orange. Nothing else on the cover changed.', steps: ['Read brand colors', 'Changed Swipe cue'], before: mid, after: mid2 },
    { day: 'Today', at: '09:20', q: 'Poster title should be the full project name', a: 'The title now says “Zonda Showcase” and stays on one line.', steps: ['Read Launch Poster', 'Changed Headline'], before: mid2, after: clone(DOC), d: 1 }] },
  { name: 'Reel cut and captions', when: 'Yesterday', msgs: [
    { day: 'Yesterday', at: '11:05', q: 'Cut the footage into three shots of the same length', a: 'The reel has three shots of 3 seconds each: Hook, Formats and Payoff.', steps: ['Watched reel-footage.mp4', 'Made 3 cuts'] },
    { day: 'Yesterday', at: '11:09', q: 'Add captions from the voiceover', a: 'I added 18 words, timed to the voice. The word being spoken is orange.', steps: ['Listened to the voiceover', 'Added 18 caption words'] }] },
  { name: 'Caption ideas', when: '12 December', msgs: [
    { day: '12 December', at: '18:30', q: 'Write a caption for the carousel, no buzzwords', a: 'I wrote it into Caption for Launch Carousel. It ends by asking people to save the post.', steps: ['Read 3 pages', 'Wrote the caption'] }] },
];
const thread = () => S.threads[S.th];
// A chat is named after its first request, then by the AI. A name the user typed is never replaced; clearing it goes back to the automatic one.
const firstWords = q => q.length < 42 ? q : q.slice(0, 42).replace(/\s+\S*$/, '') + '…';
const autoName = (t, name) => { t.auto = name; if (!t.named) t.name = name; };
S.threads.forEach(t => t.auto = t.name);
function nameChat(t, s) { t.named = !!s; t.name = s || t.auto || 'New conversation'; }
const Naming = ({ t }) => html`<input class="naming" aria-label="Name of this conversation" maxlength="80" placeholder=${t.auto || 'Name'} value=${t.name} ref=${n => n && document.activeElement !== n && n.select()} onClick=${e => e.stopPropagation()} onBlur=${e => { if (S.nam !== t) return; const s = e.target.value.trim(); if (s !== t.name) nameChat(t, s); set({ nam: null }); }} onKeyDown=${e => { e.stopPropagation(); if (e.key === 'Escape') set({ nam: null }); if (e.key === 'Enter') e.target.blur(); }} />`;
const V = () => S.pv || S.v, out = v => v.doc[v.d], page = v => out(v).pages[v.p], lay = v => page(v).layers.find(l => l.id === v.sel), clip = v => out(v).clips?.find(c => c.id === v.sel);
const length = o => o.clips ? o.clips.reduce((n, c) => n + c.dur, 0) : 0;
const go = (v, d, p = 0) => { v.d = d; v.p = p; v.sel = null; };

// Everything that changes something goes through these two: point to try it, press to keep it.
function preview(label, fn) { const n = clone(S.v); fn(n); set({ pv: n, pvl: label }); }
function commit(label, fn) {
  const n = clone(S.v); fn(n);
  if (n.d >= n.doc.length) go(n, 0);
  if (JSON.stringify(n.doc) !== JSON.stringify(S.v.doc)) { S.hist = [...S.hist.slice(0, S.at + 1), { label, when: 'Just now', doc: clone(n.doc) }]; S.at = S.hist.length - 1; }
  set({ v: n, pv: null, pvl: null, t: Math.min(S.t, Math.max(length(out(n)) - .01, 0) || S.t) });
}
const clear = () => S.pv && set({ pv: null, pvl: null });
const tryIt = (label, fn) => ({ onMouseEnter: () => preview(label, fn), onMouseLeave: clear, onClick: () => commit(label, fn) });
function step(n) { const i = S.at + n; if (!S.hist[i]) return; const v = clone(S.v); v.doc = clone(S.hist[i].doc); if (v.d >= v.doc.length) go(v, 0); if (v.p >= out(v).pages.length) v.p = 0; set({ at: i, v, pv: null }); say(n < 0 ? 'Undid: ' + S.hist[i + 1].label : 'Redid: ' + S.hist[i].label); }
let toastT; function say(toast) { clearTimeout(toastT); toastT = setTimeout(() => set({ toast: null }), 2600); set({ toast }); }
const stub = what => () => say(what + ' is not part of this prototype');

/* ---- connecting an AI: pick one, and the rest follows by itself, in one place ---- */
// Runs get ready, sign in, connected. Each part starts the next; the only thing left to do is sign in.
function link(id) {
  set({ aim: false, other: false });
  if (S.ais[id] === 'ready') { set({ agent: id, choose: false }); return $('#reply')?.focus(); }
  const run = { id, get: S.ais[id] === 'absent', at: S.ais[id] === 'absent' ? 'get' : 'sign' }, then = (ms, fn) => setTimeout(() => S.link === run && (fn(), draw()), ms);
  const done = () => { run.at = 'done'; S.ais[id] = 'ready'; S.agent = id; then(1000, () => { set({ link: null, choose: false }); $('#reply')?.focus(); S.queue.splice(0).forEach((q, i) => setTimeout(work, i * 1500, ...q)); }); };
  const sign = () => { run.at = 'sign'; S.ais[id] = 'out'; then(2600, done); };
  set({ link: run });
  if (run.get) then(2000, () => { if (id === 'opencode' && !S.tried) { S.tried = true; run.at = 'fail'; } else id === 'opencode' ? done() : sign(); }); else sign();
}
const simulate = sim => { const [agent, ais] = clone(SIMS[sim]); set({ sim, agent, ais, link: null, queue: [], skip: false, choose: false, other: false, aim: false, tried: false }); };
function Connect({ big }) {
  const L = S.link, H = big ? 'h1' : 'h4', gone = !big && !S.other && S.ais[S.agent] === 'out';
  if (!L && gone) return html`<section class="join"><${H}>${aiName(S.agent)} signed out</${H}><p class="dim">Sign in to carry on where you left off.</p><div class="acts2"><button class="btn main" onClick=${() => link(S.agent)}>Sign in</button><button class="btn" onClick=${() => set({ other: true })}>Use another AI</button></div></section>`;
  if (!L) return html`<section class=${cx('join', big && 'big')}><${H}>${S.queue.length ? 'Which AI should do this?' : 'Which AI do you use?'}</${H}><p class="dim">${big ? 'Zonda works with the account you already have. Tell it what to make, and it does the work here.' : 'Zonda works with the account you already have.'}</p>
    <div class="ais">${[...AIS].sort((a, b) => (S.ais[a[0]] === 'absent') - (S.ais[b[0]] === 'absent')).map(([id, n, d]) => html`<button key=${id} class=${cx('ai', S.agent === id && ready() && 'on')} onClick=${() => link(id)}><b>${n}</b><span class="dim cut">${d}</span><span class="end">${S.ais[id] === 'ready' ? (S.agent === id ? 'In use' : 'Connected') : S.ais[id] === 'out' ? 'On this computer' : ''}</span></button>`)}</div>
    ${big && html`<button class="btn" onClick=${() => set({ skip: true, choose: false })}>${ready() ? 'Back' : 'Skip for now'}</button>`}${!big && S.other && html`<button class="btn" onClick=${() => set({ other: false })}>Back</button>`}</section>`;
  const n = aiName(L.id), ix = ['get', 'sign', 'done'].indexOf(L.at === 'fail' ? 'get' : L.at);
  const steps = [L.get ? ['Get ' + n + ' ready', L.at === 'fail' ? 'The download stopped before it finished.' : 'Only needed once'] : [], L.id === 'opencode' ? [] : ['Sign in', 'A page opened in your browser. Finish there and this carries on by itself.'], [n + ' is connected', '']];
  return html`<section class=${cx('join', big && 'big')} aria-live="polite"><${H}>${L.at === 'done' ? 'All set' : L.at === 'fail' ? `${n} didn’t finish installing` : `Connecting ${n}`}</${H}>
    <ol class="steps">${steps.map(([t, d], i) => { const st = i < ix || L.at === 'done' ? 'ok' : i > ix ? 'next' : L.at === 'fail' ? 'bad' : 'now'; return t && html`<li class=${st}><i /><div><b>${t}</b>${(st === 'now' || st === 'bad') && d && html`<span class="dim">${d}</span>`}</div></li>`; })}</ol>
    ${L.at !== 'done' && html`<div class="acts2">${L.at === 'fail' ? html`<button class="btn main" onClick=${() => link(L.id)}>Try again</button><button class="btn" onClick=${() => set({ link: null, other: S.agent !== null })}>Choose another</button>` : html`${L.at === 'sign' && html`<button class="btn fill" onClick=${stub('Your browser')}>Open the page again</button>`}<button class="btn" onClick=${() => set({ link: null })}>Cancel</button>`}</div>`}</section>`;
}
const AiMenu = () => html`<div class="skills" role="dialog" aria-label="AI"><h4>Who answers</h4>${AIS.map(([id, n, d]) => html`<div class=${cx('sk', S.agent === id && ready() && 'on')}><button onClick=${() => link(id)}><b>${n}</b><span class="dim">${S.agent === id && ready() ? 'In use' : S.ais[id] === 'ready' ? 'Connected' : 'Connect ' + (id === 'opencode' ? 'it, no account needed' : d.replace('Your', 'your'))}</span></button></div>`)}</div>`;

/* ---- brand kits: colors, fonts, logo and voice that everything in the project follows ---- */
const kit = (v = V()) => v.doc[0].kit;
const face = f => `"${f}", ${/Serif/.test(f) ? 'Tinos, Georgia, serif' : 'Arimo, Arial, sans-serif'}`;
const role = l => l.font || (l.weight > 500 && l.size >= 76 ? 'Headings' : 'Text');
// Whatever used the old kit's color or logo gets the new one's. Colors picked by hand stay.
const useKit = k => v => { const old = kit(v); for (const o of v.doc) for (const p of o.pages) for (const l of p.layers) { const c = Object.keys(old.colors).find(c => old.colors[c] === l.color); if (c) l.color = k.colors[c]; if (l.src === old.logo) l.src = k.logo; } v.doc[0].kit = clone(k); };
const paint = (c, hex) => v => useKit({ ...kit(v), colors: { ...kit(v).colors, [c]: hex } })(v);
const logo = (x = .5, y = .5) => v => out(v).clips || newLayer(v, { id: 'logo', name: 'Logo', type: 'img', src: kit(v).logo, x, y, w: 240, opacity: 1 });
function askKit() { shut(); set({ newkit: false, tab: 'Chat', list: false, text: 'Make a brand kit from ' }); const t = $('#reply'); t?.focus(); t?.setSelectionRange(99, 99); }
function copyKit() { const k = { ...clone(kit(S.v)), id: 'mine' + S.kits.length, name: 'My brand' + (S.kits.length > 2 ? ' ' + (S.kits.length - 1) : ''), from: 'Yours' }; S.kits.push(k); S.newkit = false; commit('New kit: ' + k.name, useKit(k)); }
function Brand() {
  const k = kit(), cur = kit(S.v), l = lay(S.v), col = l && l.color, txt = l?.type === 'text';
  return html`<div class="head">Brand kits<button class="btn" aria-expanded=${S.newkit} onClick=${() => set({ newkit: !S.newkit })}>New</button></div>
  ${S.newkit && html`<div class="newkit"><button class="btn fill" onClick=${copyKit}>Copy ${cur.name}</button><button class="btn fill" data-tip="From a website, a logo or a description" onClick=${askKit}>Ask ${who()} to make one</button></div>`}
  ${S.kits.map(x => { const on = x.id === cur.id; return html`<button key=${x.id} class=${cx('kit', on && 'on')} aria-pressed=${on} ...${on ? {} : tryIt('Use ' + x.name, useKit(x))}><b class="cut">${x.name}</b><span class="dim">${on ? (JSON.stringify(x) === JSON.stringify(cur) ? 'In use' : 'In use, changed') : x.from}</span><span class="chips">${Object.values((on ? cur : x).colors).map(c => html`<i style=${{ background: c }} />`)}</span></button>`; })}
  <div class="head gap">Colors</div>${Object.entries(k.colors).map(([c, hex]) => html`<div class="col" key=${c}><button data-tip=${col ? 'Color ' + l.name + ' with it' : 'Change it everywhere it is used'} ...${col ? tryIt(c + ' ' + l.name.toLowerCase(), v => lay(v).color = kit(v).colors[c]) : { onClick: e => e.currentTarget.parentNode.querySelector('input').click() }}><i style=${{ background: hex }} />${c}</button><label class="btn">Edit<input type="color" aria-label=${'Edit ' + c} value=${hex} onInput=${e => preview(c + ' everywhere', paint(c, e.target.value))} onChange=${e => commit('Change ' + c.toLowerCase() + ' everywhere', paint(c, e.target.value))} /></label></div>`)}
  <div class="head gap">Fonts</div>${Object.entries(k.fonts).map(([r, f]) => html`<div class="col font" key=${r}><button data-tip=${txt ? 'Use it for ' + l.name : 'Used for ' + r.toLowerCase()} ...${txt ? tryIt(r + ' font', v => { lay(v).font = r; }) : {}}><b style=${{ fontFamily: face(f) }}>${f}</b><span class="dim">${r}</span></button><button class="btn" onClick=${stub('The font list')}>Edit</button></div>`)}
  <div class="head gap">Logo<button class="btn" onClick=${stub('Choosing a file')}>Replace</button></div><button class="logo" data-tip=${out(S.v).clips ? 'Goes on a page, not in a reel' : 'Add it to this page'} ...${out(S.v).clips ? {} : tryIt('Add logo', logo())}><img src=${'img/' + k.logo} alt=${k.name + ' logo'} draggable="false" /></button>
  <div class="head gap">Voice</div><textarea class="voice" id="f-voice" rows="5" aria-label="How the words should sound" data-tip=${'Read before writing anything for you'} value=${k.voice} onChange=${e => commit('Edit voice', v => { kit(v).voice = e.target.value.trim(); })} />`;
}

/* ---- commands ---- */
const newLayer = (v, l) => { l.id += '-' + page(v).layers.length; page(v).layers.push(l); v.sel = l.id; };
const SHAPES = { Rectangle: {}, Ellipse: { round: 1 }, Line: { flat: 1 } };
const shape = n => ({ id: n.toLowerCase(), name: n, type: 'shape', x: .5, y: .5, w: n === 'Line' ? 600 : 320, h: n === 'Line' ? 8 : 320, color: ORANGE, opacity: 1, ...SHAPES[n] });
const blank = (kind, w, h) => v => { const o = { id: kind + v.doc.length, name: 'New ' + kind.toLowerCase(), kind, w, h, copy: '', pages: [{ id: 'p1', name: 'Page 1', layers: [pic('Background', 'pattern-grid.jpg'), txt('Headline', .5, 'Double-click to write', 92, 700, 900)] }] };
  if (kind === 'Reel') { o.pages[0].layers = []; o.clips = clone(DOC[2].clips); o.words = []; } v.doc.push(o); go(v, v.doc.length - 1); };
const ASKS = [
  { t: 'Write a shorter headline', title: 'Shorter headline', keys: 'copy text rewrite', a: 'Shortened the headline so it holds on one glance.', do: v => { if (out(v).clips) go(v, 0); const l = page(v).layers.find(l => /head/i.test(l.name)) || page(v).layers.find(l => l.type === 'text'); if (l) { l.text = v.d === 1 ? 'Made with Zonda' : 'One file. Every feed.'; } } },
  { t: 'Make a square version of the carousel', title: 'Square carousel', keys: 'resize copy 1:1', a: 'Added a square copy. The 4:5 carousel is unchanged.', do: v => { const o = clone(v.doc[0]); o.id += '-sq' + v.doc.length; o.name = 'Launch Carousel, square'; o.h = 1080; for (const p of o.pages) for (const l of p.layers) { if (l.size) l.size *= .82; if (l.w) l.w *= .9; } v.doc.splice(1, 0, o); go(v, 1); } },
  { t: 'Add a call to action to the poster', title: 'Poster call to action', keys: 'cta button', a: 'Moved the footer up and added a call to action below it.', do: v => { const d = v.doc.findIndex(o => o.kind === 'Poster'); go(v, d); const f = page(v).layers.find(l => l.name === 'Footer'); if (f) f.y = .82; newLayer(v, txt('Call to action', .915, 'Download it today', 44, 700, 700)); } },
];
function ask(q, a) {
  const m = { day: 'Today', at: new Date().toTimeString().slice(0, 5), q, a: 'Waits here until an AI is connected.', busy: true, wait: true }, t = thread();
  if (!t.msgs.length) autoName(t, firstWords(q)); t.when = 'Today'; t.msgs.push(m); shut(); set({ tab: 'Chat', list: false, focus: m });
  ready() ? work(m, a) : S.queue.push([m, a]); draw();
}
function work(m, a) {
  m.wait = false; m.a = who() + ' is working on it'; set({ focus: m });
  setTimeout(() => { m.busy = false; if (a) { m.before = clone(S.v.doc); m.a = a.a; m.steps = ['Read ' + out(S.v).name, 'Made the change']; commit(m.q, a.do); m.after = clone(S.v.doc); m.d = S.v.d; const t = S.threads.find(t => t.msgs[0] === m); if (t && a.title) autoName(t, a.title); } else m.a = 'This prototype only plays the suggested requests. In Zonda, ' + who() + ' would answer here.'; set({ focus: m }); }, 1300);
}
function unask(m) { S.queue = S.queue.filter(q => q[0] !== m); thread().msgs = thread().msgs.filter(x => x !== m); draw(); }
function reveal(ti, m) { shut(); set({ th: ti, tab: 'Chat', list: false, focus: m }); }
function newChat() { shut(); if (thread().msgs.length) { S.threads.unshift({ name: 'New conversation', when: 'Today', msgs: [] }); S.th = 0; } set({ tab: 'Chat', list: false, focus: null }); $('#reply')?.focus(); }
const openBar = (scope = null) => { set({ open: true, scope, q: '', ix: 0, exp: false, pv: null }); $('#cmd')?.focus(); };
const shut = () => { set({ open: false, q: '', scope: null, pv: null, pvl: null }); $('#cmd')?.blur(); };

function layerCmds(v) {
  const l = lay(v), c = clip(v), L = (t, s, fn, more) => ({ g: (l || c).name, t, s, do: fn, ...more });
  if (c) return [
    L('Split here', 'at the playhead', splitAt, { k: 'S', chip: 1 }),
    L('Remove shot', 'and close the gap', v => { const o = out(v); if (o.clips.length > 1) o.clips = o.clips.filter(x => x.id !== v.sel); v.sel = null; }, { k: 'Del', chip: 1, bad: 1 }),
    L('Play first', 'move to the start', v => { const o = out(v), c = clip(v); o.clips = [c, ...o.clips.filter(x => x !== c)]; }, { chip: 1 })];
  if (!l) return [];
  const r = [];
  if (l.type === 'text') r.push(L('Larger', 'text size', v => lay(v).size *= 1.2, { chip: 1, keys: 'bigger increase' }), L('Smaller', 'text size', v => lay(v).size /= 1.2, { chip: 1, keys: 'decrease' }),
    L('Bold or regular', 'text weight', v => { const l = lay(v); l.weight = l.weight > 500 ? 400 : 700; }, { chip: 1 }));
  if (l.type !== 'img') for (const [n, c] of Object.entries(kit(v).colors)) r.push(L(n + ' color', 'brand', v => lay(v).color = c, { keys: 'colour' }));
  if (l.type === 'text') for (const a of ['left', 'center', 'right']) r.push(L('Align ' + a, 'text', v => lay(v).align = a));
  r.push(L('Center on page', '', v => { lay(v).x = .5; }, { chip: 1 }), L('Duplicate', 'layer', v => { const c = clone(lay(v)); c.y = Math.min(c.y + .08, .95); newLayer(v, c); }, { k: 'Ctrl D', chip: 1 }),
    L('Hide', 'layer', v => { lay(v).hidden = true; v.sel = null; }, { chip: 1 }), L('Delete', 'layer', v => { const p = page(v); p.layers = p.layers.filter(x => x.id !== v.sel); v.sel = null; }, { k: 'Del', chip: 1, bad: 1 }));
  return r;
}
function splitAt(v) { const o = out(v); let s = 0; for (let i = 0; i < o.clips.length; i++) { const c = o.clips[i], at = S.t - s; if (at > .1 && at < c.dur - .1) { o.clips.splice(i, 1, { ...c, dur: at }, { ...c, id: c.id + 'b' + o.clips.length, src: c.src + at, dur: c.dur - at }); return; } s += c.dur; } }
function commands() {
  const v = S.v, o = out(v), r = [];
  const back = S.hist.map((h, i) => ({ g: 'Versions', t: h.label, s: h.when + (i === S.at ? ', you are here' : ''), do: v => { v.doc = clone(h.doc); if (v.d >= v.doc.length) go(v, 0); if (v.p >= out(v).pages.length) v.p = 0; }, name: 'Go back to ' + h.label })).reverse();
  const project = [{ g: 'Projects', t: 'Zonda Showcase', s: 'open now', run: shut }, { g: 'Projects', t: 'New project', s: 'choose what to make first', run: () => { shut(); set({ start: true }); } }, { g: 'Projects', t: 'Open a folder', s: 'any folder on this computer', run: stub('The folder picker') }];
  const make = [['Carousel', 'pages people swipe', 1080, 1350], ['Poster', 'one still image', 1080, 1080], ['Reel', 'vertical video', 1080, 1920]].map(([k, s, w, h]) => ({ g: 'Make', t: 'New ' + k.toLowerCase(), s, keys: 'create add deliverable static timed video image', do: blank(k, w, h), then: () => set({ start: false, open: false }) }));
  const outs = v.doc.map((x, d) => ({ g: 'Go to', t: x.name, s: x.kind + (d === v.d ? ', open now' : ''), keys: 'open show', do: v => go(v, d), then: () => set({ open: false }) }));
  const pages = o.pages.map((x, p) => ({ g: 'Pages', t: x.name, s: 'page ' + (p + 1), do: v => go(v, v.d, p) }));
  if (S.start) return [...make, { ...project[0], s: 'opened today', t: 'Zonda Showcase', g: 'Recent', run: () => { shut(); set({ start: false }); } }, project[2]];
  if (S.scope === 'Versions') return back;
  if (S.scope === 'Projects') return project;
  if (S.scope === 'Outputs') return [...outs, ...make];
  if (S.scope === 'Make') return make;
  if (S.scope === 'Pages') return pages;
  const asks = ASKS.map(a => ({ g: 'Ask Zonda', t: a.t, s: '', keys: a.keys + ' ask ai agent', run: () => ask(a.t, a), chip: !clip(v) }));
  r.push(...layerCmds(v));
  if (o.clips && !clip(v)) r.push({ g: o.name, t: 'Split here', s: 'at the playhead', k: 'S', do: splitAt, chip: 1 }, { g: o.name, t: S.play ? 'Pause' : 'Play', s: '', k: 'Space', run: () => { shut(); toggle(); }, chip: 1 });
  for (const [n, ra, w, h] of SIZES) if (w !== o.w || h !== o.h) r.push({ g: o.name, t: `${n} ${ra}`, s: `resize to ${w} × ${h}`, keys: 'resize format preset platform instagram tiktok youtube story', do: v => { out(v).w = w; out(v).h = h; }, chip: !clip(v) });
  if (!o.clips) r.push({ g: o.name, t: 'Add text', s: '', k: 'T', do: v => newLayer(v, txt('Text', .5, 'New text', 72, 700, 700)), chip: !clip(v) }, ...Object.keys(SHAPES).map(n => ({ g: o.name, t: 'Add ' + n.toLowerCase(), s: '', keys: 'shape insert circle box', do: v => newLayer(v, shape(n)) })),
    { g: o.name, t: 'Add page', s: '', do: addPage });
  r.push({ g: o.name, t: S.v.safe ? 'Hide safe area' : 'Show safe area', s: 'where app buttons cover the picture', keys: 'zones guides', do: v => { v.safe = !v.safe; } });
  r.splice(v.sel ? layerCmds(v).length : 0, 0, ...asks);
  r.push(...S.kits.filter(k => k.id !== kit(v).id).map(k => ({ g: 'Brand', t: 'Use ' + k.name, s: 'colors, fonts and logo', keys: 'brand kit theme style', do: useKit(k) })), { g: 'Brand', t: 'Open brand', s: 'kits, colors, fonts, logo, voice', keys: 'kit', run: () => { shut(); set({ side: 'Brand' }); } });
  r.push(...SKILLS.map(k => ({ g: 'Skills', t: k.n, s: k.d, keys: 'skill agent', run: () => useSkill(k) })), ...MEDIA.filter(fits).map(m => ({ g: 'Media', t: m[0], s: 'add to ' + (o.clips ? 'the reel' : 'this page'), keys: 'media image video insert place', do: addMedia(m) })));
  const past = S.threads.flatMap((t, ti) => [...t.msgs].reverse().map(m => ({ g: 'You asked before', t: m.q, s: m.day + ', ' + t.name, keys: 'past messages chat history ' + m.a, run: () => reveal(ti, m) })));
  if (S.scope === 'Messages') return past;
  r.push(...outs, ...pages.slice(o.pages.length > 1 ? 0 : 1), ...make,
    ...[['Generate an image', 'Ctrl Shift G'], ['Generate a video', 'Ctrl Shift V'], ['Generate a voiceover', ''], ['Remove a background', ''], ['Erase part of a picture', 'Ctrl Shift M']].map(([t, k]) => ({ g: 'Make', t, s: '', k, keys: 'ai media', run: stub(t) })),
    { g: 'Project', t: 'Export', s: 'save files to share', k: 'Ctrl E', run: () => { shut(); set({ exp: true }); } }, { g: 'Project', t: 'See earlier versions', s: 'history', k: 'Ctrl Shift H', run: () => openBar('Versions') },
    { g: 'Project', t: 'Find a past message', s: 'everything you asked for', keys: 'chat history conversation', run: () => openBar('Messages') }, { g: 'Project', t: 'New conversation', s: 'with ' + who(), keys: 'chat thread', run: newChat }, { g: 'Project', t: 'Rename this conversation', s: thread().name, keys: 'chat name title', run: () => { shut(); set({ tab: 'Chat', list: false, nam: thread() }); } },
    { g: 'Project', t: 'Undo', s: S.at ? S.hist[S.at].label : '', k: 'Ctrl Z', run: () => { shut(); step(-1); } }, { g: 'Project', t: 'Redo', s: '', k: 'Ctrl Shift Z', run: () => { shut(); step(1); } },
    ...project.slice(1), { g: 'Settings', t: ready() ? 'Use another AI' : 'Connect your AI', s: 'Claude, ChatGPT, Gemini or OpenCode', keys: 'agent provider connect account sign in', k: 'Ctrl Shift K', run: () => { shut(); set({ tab: 'Chat', list: false, aim: ready() }); } }, { g: 'Settings', t: 'Cambiar a español', s: 'language', keys: 'language spanish locale idioma', run: stub('Spanish') });
  if (S.q) r.push(...past);
  return r;
}
const addPage = v => { const o = out(v), n = o.pages.length + 1; o.pages.push({ id: 'p' + n + Date.now(), name: 'Page ' + n, layers: [pic('Background', 'pattern-grid.jpg'), txt('Headline', .5, 'Double-click to write', 92, 700, 900)] }); v.p = n - 1; v.sel = null; };
function found() {
  const words = S.q.toLowerCase().split(/\s+/).filter(Boolean), all = commands();
  if (!words.length) return all;
  const hit = all.map((c, i) => { const t = c.t.toLowerCase(), hay = `${t} ${c.s || ''} ${c.g} ${c.keys || ''}`.toLowerCase(); return words.every(w => hay.includes(w)) && { c, n: (t.startsWith(words[0]) ? 0 : words.every(w => t.includes(w)) ? 100 : 200) + i / 100 }; }).filter(Boolean).sort((a, b) => a.n - b.n).map(x => x.c);
  if (S.start) hit.push({ g: 'Make it for me', t: `“${S.q}”`, s: ready() ? 'with ' + who() : 'connects your AI first', run: () => { set({ start: false }); ask(S.q); } }); else if (!S.scope) hit.push({ g: 'Ask Zonda', t: `“${S.q}”`, s: ready() ? 'ask ' + who() : 'connects your AI first', run: () => ask(S.q, ASKS.find(a => a.t.toLowerCase() === S.q.toLowerCase())) });
  return hit;
}
function point(i, list = found()) { const c = list[i]; if (!c) return; S.ix = i; const f = c.do; f && !S.start ? preview(c.name || c.t, f) : set({ pv: null, pvl: null }); }
function run(c) { if (!c) return; if (c.do) { commit(c.name || c.t, c.do); shut(); c.then?.(); } else c.run(); }

function Bar() {
  const list = S.open ? found() : [], v = S.v, one = lay(v) || clip(v), ref = useRef();
  useLayoutEffect(() => { ref.current?.querySelector('.hi')?.scrollIntoView({ block: 'nearest' }); });
  const key = e => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); if (!S.open) return set({ open: true }); point(S.pv || S.ix ? (S.ix + (e.key === 'ArrowDown' ? 1 : -1) + list.length) % list.length : e.key === 'ArrowDown' ? (S.touched ? 1 : 0) : list.length - 1, list); S.touched = true; }
    else if (e.key === 'Enter') run(list[S.ix]);
    else if (e.key === 'Escape') { e.stopPropagation(); S.q ? set({ q: '', ix: 0, pv: null }) : shut(); }
    else if (e.key === 'Backspace' && !S.q) S.scope ? set({ scope: null, ix: 0 }) : one && set({ v: { ...v, sel: null } });
  };
  let g;
  return html`<div class=${cx('bar', S.open && 'is')} role="search"><div class="box">
    <div class="field" onMouseDown=${e => { if (e.target.id !== 'cmd' && e.target.tagName !== 'BUTTON') { e.preventDefault(); $('#cmd').focus(); } }}>
      ${S.scope ? html`<button class="tok cut" onClick=${() => openBar()} data-tip="Search everything">${S.scope}</button>` : one && !S.start && html`<button class="tok cut" data-tip="Commands act on this. Click to let go" onClick=${() => set({ v: { ...v, sel: null } })}>${one.name}</button>`}
      <input id="cmd" autocomplete="off" spellcheck="false" aria-label="Search, run a command, or ask for a change" placeholder=${S.start ? 'Describe what you want to make' : S.scope ? 'Filter' : one ? 'Change it, or ask' : 'Search, or ask for a change'} value=${S.q}
        onFocus=${() => S.open || set({ open: true, ix: 0, touched: false, exp: false })} onInput=${e => { S.touched = false; set({ q: e.target.value, ix: 0, open: true, pv: null, pvl: null }); }} onKeyDown=${key} />
      <kbd>${S.open ? 'Esc' : 'Ctrl K'}</kbd></div>
    ${S.open && html`<div class="menu" ref=${ref} role="listbox" onMouseLeave=${clear} onMouseDown=${e => e.preventDefault()}>
      ${list.length ? list.map((c, i) => html`${c.g !== g && (g = c.g, html`<h4>${c.g}</h4>`)}<button class=${cx('row', i === S.ix && 'hi')} role="option" aria-selected=${i === S.ix} tabindex="-1" onMouseMove=${() => (i !== S.ix || !S.pv && c.do) && point(i, list)} onClick=${() => run(c)}><span class="cut">${c.t}</span><span class="s cut">${c.s}</span>${c.k && html`<kbd>${c.k}</kbd>`}</button>`) : html`<div class="row dim">Nothing matches. Try a shorter word.</div>`}</div>
      <div class="foot"><span class="cut">${S.pv ? 'This is how it would look. Enter keeps it.' : list[S.ix]?.g === 'Ask Zonda' ? (ready() ? who() : 'Your AI') + ' does it. You can undo it.' : S.start ? 'Enter to start' : 'Point at a command to see it first'}</span><span>↑ ↓ to move</span></div>`}
  </div></div>`;
}

/* ---- pictures ---- */
const U = n => `calc(${n}*100cqmin/1080)`;
const frame = s => `img/reel-${String(Math.min(18, Math.floor(s * 2) + 1)).padStart(2, '0')}.jpg`;
function Layer({ l, live, sel }) {
  const st = { left: l.x * 100 + '%', top: l.y * 100 + '%', width: U(l.w), opacity: l.opacity, zIndex: 1 };
  if (l.type === 'text') Object.assign(st, { fontSize: U(l.size), fontWeight: l.weight, fontFamily: face(kit().fonts[role(l)]), color: l.color, textAlign: l.align });
  if (l.type === 'shape') Object.assign(st, { height: U(l.h), background: l.color, borderRadius: l.round ? '50%' : 0 });
  const editing = live && S.edit === l.id;
  const on = live && { onMouseEnter: () => S.hover !== l.id && set({ hover: l.id }), onMouseLeave: () => set({ hover: null }), onPointerDown: e => !editing && drag(e, l),
    onDblClick: e => { if (l.type !== 'text') return; set({ edit: l.id }); const n = e.currentTarget; n.focus(); getSelection().selectAllChildren(n); } };
  return html`<div class=${cx('l', sel && 'sel', live && S.hover === l.id && 'hov')} style=${st} ...${on || {}} contenteditable=${editing ? 'plaintext-only' : undefined} onBlur=${editing ? e => { const s = e.currentTarget.innerText.trim(); set({ edit: null }); if (s && s !== l.text) commit('Edit ' + l.name.toLowerCase(), v => { const x = page(v).layers.find(x => x.id === l.id); if (x) x.text = s; }); } : undefined} onKeyDown=${editing ? e => { e.stopPropagation(); if (e.key === 'Escape') e.currentTarget.blur(); } : undefined}>${l.type === 'text' ? l.text : l.type === 'img' ? html`<img src=${'img/' + l.src} alt="" draggable="false" />` : ''}</div>`;
}
function drag(e, l) {
  if (e.button) return; e.stopPropagation(); if (S.open) shut();
  set({ v: { ...S.v, sel: l.id } });
  const r = e.currentTarget.closest('.page').getBoundingClientRect(), x0 = e.clientX, y0 = e.clientY; let fn;
  const move = e => { if (!fn && Math.hypot(e.clientX - x0, e.clientY - y0) < 4) return; let x = l.x + (e.clientX - x0) / r.width, y = l.y + (e.clientY - y0) / r.height; const mid = Math.abs(x - .5) < .015; if (mid) x = .5; S.guide = mid; fn = v => { const n = lay(v); if (n) { n.x = x; n.y = y; } }; preview(null, fn); };
  const up = () => { removeEventListener('pointermove', move); removeEventListener('pointerup', up); S.guide = false; if (fn) commit('Move ' + l.name.toLowerCase(), fn); };
  addEventListener('pointermove', move); addEventListener('pointerup', up);
}
function Page({ o, p = 0, t, live, style, children }) {
  const pg = o.pages[p], v = V(); let body;
  if (o.clips) {
    let s = 0, src = 0; for (const c of o.clips) { if (t < s + c.dur) { src = c.src + t - s; break; } s += c.dur; src = c.src + c.dur - .01; }
    const w = o.words.find(w => t >= w[1] && t < w[1] + .4), near = o.words.filter(w => w[1] <= t && w[1] > t - 1.6).slice(-3);
    body = html`<img class="bgi" src=${frame(src)} alt="" />${t >= 6 && html`<${Layer} l=${{ ...mark(.33, 320), src: kit().logo }} />`}${near.length > 0 && html`<div class="l" style=${{ left: '50%', top: '80%', width: U(900), fontSize: U(84), fontWeight: 700, textAlign: 'center', fontFamily: face(kit().fonts.Headings), color: kit().colors.Text }}>${near.map(n => html`<span style=${{ color: n === w ? kit().colors.Accent : kit().colors.Text }}>${n[0]} </span>`)}</div>`}`;
  } else body = pg.layers.filter(l => !l.hidden).map(l => l.type === 'bg' ? html`<img class="bgi" key=${l.id} src=${'img/' + l.src} alt="" draggable="false" />` : html`<${Layer} key=${l.id} l=${l} live=${live} sel=${live && v.sel === l.id} />`);
  return html`<div class=${cx('page', live && 'live')} style=${{ aspectRatio: `${o.w}/${o.h}`, ...style }} onDragOver=${live ? e => { if (!S.dragging) return; e.preventDefault(); const q = e.currentTarget.getBoundingClientRect(); S.at2 = [(e.clientX - q.left) / q.width, (e.clientY - q.top) / q.height]; preview('Add ' + S.dragging[0], addMedia(S.dragging, ...S.at2)); } : undefined} onDrop=${live ? e => { e.preventDefault(); if (S.dragging) commit('Add ' + S.dragging[0], addMedia(S.dragging, ...S.at2)); S.dragging = null; } : undefined} onPointerDown=${live ? () => { S.open && shut(); S.v.sel && set({ v: { ...S.v, sel: null } }); } : undefined}>${body}${live && S.guide && html`<div class="guide" />`}${live && v.safe && html`<div class="safe" />`}${children}</div>`;
}
const box = (o, m) => { const k = m / Math.max(o.w, o.h); return { width: o.w * k + 'px', height: o.h * k + 'px' }; };
// Moving across a thumbnail goes through its pages, or through the film.
function Thumb({ o, m }) {
  const [x, setX] = useState(null), n = o.clips ? 6 : o.pages.length, i = x === null ? 0 : Math.min(n - 1, Math.floor(x * n));
  return html`<div class="thumb" style=${box(o, m)} onMouseMove=${e => { const r = e.currentTarget.getBoundingClientRect(); setX(Math.max(0, (e.clientX - r.left) / r.width)); }} onMouseLeave=${() => setX(null)}>
    <${Page} o=${o} p=${o.clips ? 0 : i} t=${x === null ? 7 : x * length(o)} style=${{ width: '100%' }} />${n > 1 && html`<div class="ticks">${Array.from({ length: n }, (_, j) => html`<i class=${j === i && 'on'} />`)}</div>`}</div>`;
}
const now = () => S.ht ?? S.t;
// The open menu never covers the picture: the picture moves down and fits what is left.
const INSET = 316, inset = H => S.open && H - INSET > 170 ? INSET : 0;
function Stage() {
  const v = V(), o = out(v), ref = useRef(), [r, setR] = useState([600, 500]);
  useLayoutEffect(() => { const ro = new ResizeObserver(([e]) => setR([e.contentRect.width, e.contentRect.height])); ro.observe(ref.current); return () => ro.disconnect(); }, []);
  const top = inset(r[1]), k = Math.max(.02, Math.min((r[0] - 40) / o.w, (r[1] - top - 32) / o.h));
  return html`<div class="stage"><div class="fit" ref=${ref} onPointerDown=${e => e.target === e.currentTarget && set({ v: { ...S.v, sel: null } })}><${Page} o=${o} p=${v.p} t=${now()} live=${!o.clips} style=${{ width: o.w * k + 'px', height: o.h * k + 'px', translate: `0 ${top / 2}px` }} /></div><${Note} /></div>`;
}
const Note = () => { const v = V(), o = out(v), h = S.hover && page(v).layers.find(l => l.id === S.hover); return html`<div class="note num">${S.pv && S.pvl ? html`<b class="cut">Preview: ${S.pvl}</b>` : h ? html`<span>${h.name}. ${h.type === 'text' ? 'Double-click to write, drag to move' : 'Drag to move'}</span>` : html`<span>${o.w} × ${o.h}</span>`}</div>`; };

/* ---- panels ---- */
// Media. Pointing shows it on the page, pressing or dragging adds it.
const MEDIA = [['hero-gradient', 'jpg', 'Image'], ['poster-sunset', 'jpg', 'Image'], ['pattern-grid', 'jpg', 'Image'], ['brand-mark', 'png', 'Image'], ['reel-footage', '', 'Video, 0:09'], ['music-bed', '', 'Audio, 0:09']];
const addMedia = ([n, ext, kind], x = .5, y = .5) => v => { const o = out(v); if (o.clips) { if (kind[0] === 'V') o.clips.push({ id: 'shot-' + o.clips.length + 'm', name: n, src: 0, dur: 3 }); } else if (ext) newLayer(v, { id: n, name: n.replace('-', ' ').replace(/^./, c => c.toUpperCase()), type: 'img', src: n + '.' + ext, x, y, w: n === 'brand-mark' ? 240 : 560, opacity: 1 }); };
const fits = ([, ext, kind]) => out(S.v).clips ? kind[0] === 'V' : !!ext;
function MediaItem({ m }) {
  const [x, setX] = useState(null), [n, ext, kind] = m, ok = fits(m), used = !ext ? 'Used in Launch Reel' : S.v.doc.filter(o => JSON.stringify(o.pages).includes(n + '.')).map(o => o.name).join(', ');
  return html`<button class=${cx('med', !ok && 'no')} draggable=${ok} data-tip=${ok ? (used.startsWith('Used') ? used : used ? 'Used in ' + used : 'Not used yet') : ext ? 'Goes on a page, not in a reel' : 'Goes in a reel'} onDragStart=${e => { S.dragging = m; e.dataTransfer.setData('text/plain', n); }} onDragEnd=${() => { S.dragging = null; clear(); }}
    onMouseEnter=${() => ok && preview('Add ' + n, addMedia(m))} onMouseLeave=${() => { setX(null); clear(); }} onMouseMove=${e => { const r = e.currentTarget.getBoundingClientRect(); setX((e.clientX - r.left) / r.width); }} onClick=${() => ok ? commit('Add ' + n, addMedia(m)) : say(ext ? 'Open a page to use this' : 'Open a reel to use this')}>
    <span class="pic">${ext ? html`<img src=${'img/' + n + '.' + ext} alt="" draggable="false" />` : kind[0] === 'V' ? html`<img src=${frame((x ?? .75) * 9)} alt="" draggable="false" />${x !== null && html`<i style=${{ left: x * 100 + '%' }} />`}` : html`<span class="wave">${wave(26, 1.1)}</span>`}</span><span class="cut">${n}</span><span class="dim">${kind}</span></button>`;
}
const Media = () => html`<div class="head">In this project<button class="btn" data-tip="Your originals are never changed" onClick=${stub('Importing')}>Import</button></div><div class="grid">${MEDIA.map(m => html`<${MediaItem} key=${m[0]} m=${m} />`)}</div><p class="drop dim">Drop files anywhere in the window to add them</p>`;
const Left = () => html`<div class="tabs" role="tablist">${['Project', 'Media', 'Brand'].map(t => html`<button role="tab" aria-selected=${S.side === t} class=${cx('btn', S.side === t && 'on')} onClick=${() => set({ side: t })}>${t}</button>`)}</div>${S.side === 'Project' ? html`<${Outputs} /><${Layers} />` : S.side === 'Media' ? html`<${Media} />` : html`<${Brand} />`}`;
// Skills. What the AI knows how to do; they live where you talk to it.
const SKILLS = [['Hook Writer', 'Opening lines that stop the scroll', 1], ['Ad Variant Matrix', 'Several versions of one ad to test', 1], ['Visual Brand QA', 'Checks colors, type and spacing', 1], ['Repurposer', 'Turns a video into a reel, carousel and post', 1], ['Design Cheat Sheet', 'Layout rules it follows', 0]].map(([n, d, on]) => ({ n, d, on: !!on }));
const useSkill = k => { k.on = true; shut(); set({ skill: k.n, skills: false, tab: 'Chat', list: false }); $('#reply')?.focus(); };
const Skills = () => html`<div class="skills" role="dialog" aria-label="Skills"><h4>What ${who()} knows how to do</h4>${SKILLS.map(k => html`<div class=${cx('sk', !k.on && 'off')}><button onClick=${() => useSkill(k)}><b>${k.n}</b><span class="dim">${k.d}</span></button><button class="switch" role="switch" aria-checked=${k.on} aria-label=${k.n} data-tip=${k.on ? 'Used whenever it helps' : 'Only when you pick it'} onClick=${() => { k.on = !k.on; draw(); }} /></div>`)}<footer><span class="dim">Switches for</span>${['This project', 'All projects'].map(x => html`<button class=${cx('btn', S.scope2 === x && 'on')} onClick=${() => set({ scope2: x })}>${x}</button>`)}</footer></div>`;
function Outputs() {
  const v = V();
  return html`<div class="head">Outputs<button class="btn" data-tip="New carousel, poster or reel" onClick=${() => openBar('Make')}>New</button></div>
  ${v.doc.map((o, d) => html`<div class=${cx('out', d === v.d && 'on')} key=${o.id} role="button" tabindex="0" onKeyDown=${e => e.key === 'Enter' && e.target === e.currentTarget && commit('', v => go(v, d))} onClick=${() => S.ren === d || commit('', v => go(v, d))}><div class="th"><${Thumb} o=${o} m=${58} /></div>
    <div style="flex:1">${S.ren === d ? html`<input aria-label="Name" value=${o.name} ref=${n => n && document.activeElement !== n && n.select()} onBlur=${e => { const s = e.target.value.trim(); S.ren = null; s && s !== v.doc[d].name ? commit('Rename to ' + s, v => { v.doc[d].name = s; }) : draw(); }} onKeyDown=${e => { e.stopPropagation(); if (e.key === 'Escape') e.target.value = o.name; if (e.key === 'Enter' || e.key === 'Escape') e.target.blur(); }} />` : html`<div class="cut">${o.name}</div>`}
    <div class="dim cut">${o.clips ? `Reel, ${length(o).toFixed(0)} seconds` : o.pages.length > 1 ? `${o.kind}, ${o.pages.length} pages` : o.kind}</div></div>
    ${S.ren !== d && html`<button class="btn more" onClick=${e => { e.stopPropagation(); set({ ren: d }); }}>Rename</button>`}</div>`)}`;
}
function Layers() {
  const v = V(), o = out(v); if (o.clips) return null;
  return html`<div class="head" style="margin-top:14px">Layers<button class="btn" data-tip="Add text to this page" data-key="T" ...${tryIt('Add text', v => newLayer(v, txt('Text', .5, 'New text', 72, 700, 700)))}>Add text</button></div>
  ${[...page(v).layers].reverse().map(l => html`<div key=${l.id} class=${cx('lay', S.hover === l.id && 'hov', v.sel === l.id && 'on', l.hidden && 'off')} onMouseEnter=${() => set({ hover: l.id })} onMouseLeave=${() => set({ hover: null })}><button class="cut" disabled=${l.locked} onClick=${() => set({ v: { ...S.v, sel: l.id } })}>${l.name}</button>${l.type !== 'bg' && html`<button class="btn" onClick=${() => commit((l.hidden ? 'Show ' : 'Hide ') + l.name.toLowerCase(), v => { const x = page(v).layers.find(x => x.id === l.id); x.hidden = !x.hidden; })}>${l.hidden ? 'Show' : 'Hide'}</button>`}</div>`)}`;
}
function Edit() {
  const v = V(), l = lay(v), c = clip(v), o = out(v), was = lay(S.v);
  if (c) return html`<div class="sec"><b>${c.name}</b><span class="dim num">${c.dur.toFixed(1)} seconds</span>${layerCmds(S.v).map(c => html`<button class=${cx('btn fill', c.bad && 'bad')} data-key=${c.k} data-tip=${c.s} ...${tryIt(c.t, c.do)}>${c.t}</button>`)}</div>`;
  if (!l || !was) return html`<h4>Size</h4>${SIZES.map(([n, ra, w, h]) => html`<button class=${cx('size', out(S.v).w === w && out(S.v).h === h && 'on')} ...${tryIt(`${n} ${ra}`, v => { out(v).w = w; out(v).h = h; })}><i style=${{ '--w': w / Math.max(w, h), '--h': h / Math.max(w, h) }} /><span style="flex:1">${n}</span><span class="dim num">${ra}</span></button>`)}
    ${!o.clips && html`<h4>Add</h4><div class="sec" style="padding-top:4px"><div class="seg">${Object.keys(SHAPES).map(n => html`<button class="btn fill" ...${tryIt('Add ' + n.toLowerCase(), v => newLayer(v, shape(n)))}>${n}</button>`)}</div></div>`}
    <h4>Guides</h4><div class="sec" style="padding-top:4px"><button class=${cx('btn fill')} data-tip="Where app buttons and captions cover the picture" ...${tryIt('Safe area', v => { v.safe = !v.safe; })}>${S.v.safe ? 'Hide' : 'Show'} safe area</button></div>`;
  const sl = (name, k, min, max, st) => html`<label>${name}<input type="range" id=${'f-' + k} min=${min} max=${max} step=${st} value=${l[k]} onInput=${e => preview(null, v => lay(v)[k] = +e.target.value)} onChange=${e => commit(name + ' of ' + l.name.toLowerCase(), v => lay(v)[k] = +e.target.value)} /></label>`;
  return html`<div class="sec"><b>${l.name}</b>
    ${l.type === 'text' && html`<label>Words<textarea id="f-text" rows="3" value=${l.text} onInput=${e => preview(null, v => lay(v).text = e.target.value)} onChange=${e => commit('Edit ' + l.name.toLowerCase(), v => lay(v).text = e.target.value)} /></label>${sl('Size', 'size', 20, 220, 1)}
      <div class="seg">${['left', 'center', 'right'].map(a => html`<button class=${cx('btn', was.align === a ? 'on' : 'fill')} ...${tryIt('Align ' + a, v => lay(v).align = a)}>${a[0].toUpperCase() + a.slice(1)}</button>`)}</div>`}
    ${l.type !== 'text' && sl('Width', 'w', 40, 1080, 1)}
    ${l.type !== 'img' && html`<label>Brand colors</label><div class="sw">${Object.entries(kit(S.v).colors).map(([n, c]) => html`<button aria-label=${n} data-tip=${n} class=${was.color === c && 'on'} style=${{ background: c }} ...${tryIt(n + ' ' + l.name.toLowerCase(), v => lay(v).color = c)} />`)}</div>`}
    ${l.type === 'text' && html`<label>Brand fonts</label><div class="seg">${Object.entries(kit(S.v).fonts).map(([r, f]) => html`<button class=${cx('btn', role(was) === r ? 'on' : 'fill')} data-tip=${f} style=${{ fontFamily: face(f) }} ...${tryIt(r + ' font', v => { lay(v).font = r; })}>${r}</button>`)}</div>`}
    ${sl('Opacity', 'opacity', 0, 1, .01)}
    <div class="seg">${layerCmds(S.v).filter(c => ['Duplicate', 'Delete'].includes(c.t)).map(c => html`<button class=${cx('btn fill', c.bad && 'bad')} data-key=${c.k} data-tip=${c.t + ' this layer'} ...${tryIt(c.t, c.do)}>${c.t}</button>`)}</div></div>`;
}
const show = (m, k) => v => { v.doc = clone(m[k]); go(v, Math.min(m.d || 0, v.doc.length - 1)); };
function Msg({ m, last }) {
  const [open, setOpen] = useState(false), ol = useRef(), undone = m.before && JSON.stringify(S.v.doc) === JSON.stringify(m.before);
  useLayoutEffect(() => { open && ol.current?.scrollIntoView({ block: 'nearest' }); }, [open]);
  return html`<article class=${cx('msg', S.focus === m && 'here')}><p class="you">${m.q}</p><p aria-live="polite"><span class=${m.wait && 'dim'}>${m.a}</span>${m.busy && !m.wait && html`<i class="work-on" />`}${m.wait && html`<button class="btn un" onClick=${() => unask(m)}>Remove</button>`}</p>
    ${m.steps && html`<div class="acts"><button class="btn" aria-expanded=${open} onClick=${() => setOpen(!open)}>${m.steps.length} steps</button>${m.before && html`<button class="btn" data-tip="Point to compare. Nothing changes" onMouseEnter=${() => preview('Before this', show(m, 'before'))} onMouseLeave=${clear}>Before</button><button class="btn" data-tip="Point to compare. Nothing changes" onMouseEnter=${() => preview('After this', show(m, 'after'))} onMouseLeave=${clear}>After</button>
      <button class="btn" disabled=${undone} data-tip=${last ? 'Take back what was done here' : 'Also takes back everything after it. You can undo this'} onClick=${() => { commit((last ? 'Undo: ' : 'Go back to before: ') + m.q, show(m, 'before')); say('Done. Undo brings it back'); }}>${undone ? 'Undone' : last ? 'Undo' : 'Go back'}</button>`}</div>`}
    ${open && html`<ol ref=${ol}>${m.steps.map(s => html`<li>${s}</li>`)}</ol>`}<time class="num">${m.at}</time></article>`;
}
function Chat() {
  const t = thread(), log = useRef(), text = S.text, setText = text => set({ text }); let day;
  useLayoutEffect(() => { const el = log.current; if (!el) return; const f = el.querySelector('.here'); f && f !== el.querySelector('.msg:last-of-type') ? f.scrollIntoView({ block: 'center' }) : el.scrollTop = el.scrollHeight; }, [S.th, S.focus, t.msgs.length, S.list, S.focus?.busy, S.link?.at, ready(), S.other]);
  const send = () => { const q = text.trim(); if (!q || t.msgs.at(-1)?.busy && ready()) return; setText(''); const k = S.skill; S.skill = null; S.skills = false; ask(k ? k + ': ' + q : q, ASKS.find(a => a.t.toLowerCase() === q.toLowerCase())); };
  return html`<div class="chat"><div class="thr">${S.nam === t && !S.list ? html`<${Naming} t=${t} />` : html`<button class="btn cut" aria-expanded=${S.list} data-tip="Past conversations" onClick=${() => set({ list: !S.list, nam: null })}><span class="cut">${t.name}</span><i class=${cx('chev', S.list && 'up')} /></button>${!S.list && html`<button class="btn ren" onClick=${() => set({ nam: t })}>Rename</button>`}`}<button class="btn" data-tip="Start a new conversation" onClick=${newChat}>New</button></div>
  ${S.list ? html`<div class="log">${S.threads.map((x, i) => html`<div class=${cx('conv', i === S.th && 'on')} role="button" tabindex="0" onKeyDown=${e => { if (e.target !== e.currentTarget) return; if (e.key === 'Enter') set({ th: i, list: false, focus: null }); if (e.key === 'F2') set({ nam: x }); }} onClick=${() => S.nam === x || set({ th: i, list: false, focus: null, nam: null })}>${S.nam === x ? html`<${Naming} t=${x} />` : html`<b class="cut">${x.name}</b><span class="when dim">${x.when}</span><button class="btn ren" onClick=${e => { e.stopPropagation(); set({ nam: x }); }}>Rename</button>`}<span class="dim cut">${x.msgs.at(-1)?.q || 'Nothing sent yet'}</span></div>`)}<button class="conv" onClick=${() => openBar('Messages')}><b>Find a message</b><span class="dim" /><span class="dim">Search everything you asked</span></button></div>`
  : html`<div class="log" ref=${log} role="log">${t.msgs.map((m, i) => html`${m.day !== day && (day = m.day, html`<h5>${m.day}</h5>`)}<${Msg} key=${m.day + m.at + m.q} m=${m} last=${i === t.msgs.length - 1} />`)}${!t.msgs.length && html`<p class="dim none">Say what you want changed. You can undo anything ${who()} does.</p>`}</div>`}
  ${!S.list && (S.link || !ready()) && html`<${Connect} />`}<div class="say">${S.skills && html`<${Skills} />`}${S.aim && html`<${AiMenu} />`}${!S.list && !text && !S.skill && !S.skills && !S.aim && !S.link && ready() && html`<div class="tries">${ASKS.map(a => html`<button class="btn" onClick=${() => ask(a.t, a)}>${a.t}</button>`)}</div>`}<textarea id="reply" rows="2" aria-label=${'Message ' + who()} placeholder=${ready() ? 'Message ' + who() : 'Say what you want changed'} value=${text} onInput=${e => setText(e.target.value)} onKeyDown=${e => { if (!e.ctrlKey && !e.metaKey) e.stopPropagation(); if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); send(); } }} /><button class="btn main" disabled=${!text.trim()} onClick=${send}>Send</button><span class="with">${ready() && html`<button class=${cx('btn', S.aim && 'on')} aria-expanded=${S.aim} data-tip="Use another AI" onClick=${() => set({ aim: !S.aim, skills: false })}>${who()}<i class="chev up" /></button>`}${!S.skill && html`<button class=${cx('btn', S.skills && 'on')} aria-expanded=${S.skills} data-tip=${'What ' + who() + ' knows how to do'} onClick=${() => set({ skills: !S.skills, aim: false })}>Skills</button>`}${S.skill && html`<button class="tok cut" data-tip="Click to remove" onClick=${() => set({ skill: null })}>${S.skill}</button>`}</span></div></div>`;
}
const Side = () => html`<div class="tabs" role="tablist">${['Chat', 'Edit', 'Caption'].map(t => html`<button role="tab" aria-selected=${S.tab === t} class=${cx('btn', S.tab === t && 'on')} onClick=${() => set({ tab: t })}>${t}</button>`)}</div>
  ${S.tab === 'Edit' ? html`<${Edit} />` : S.tab === 'Chat' ? html`<${Chat} />` : html`<div class="sec"><label>Posted with ${out(V()).name}<textarea id="f-copy" rows="12" value=${out(V()).copy} onChange=${e => commit('Edit caption', v => { out(v).copy = e.target.value; })} /></label></div>`}`;
function Strip() {
  const v = V(), o = out(S.v); if (o.clips) return html`<${Timeline} />`;
  return html`<div class="strip">${o.pages.map((p, i) => html`<button key=${p.id} class=${i === S.v.p && 'on'} ...${tryIt(p.name, v => go(v, v.d, i))}><${Page} o=${out(v).id === o.id ? out(v) : o} p=${i} style=${box(o, 72)} /><span>${p.name}</span></button>`)}<button class="add" data-tip="Add a page" aria-label="Add a page" onClick=${() => commit('Add page', addPage)}>+</button></div>`;
}
const wave = (n, a) => Array.from({ length: n }, (_, i) => html`<i style=${{ height: 12 + 70 * Math.abs(Math.sin(i * a) * Math.sin(i * .13 + a)) + '%' }} />`);
const W1 = wave(150, 1.7), W2 = wave(150, .6), clock = s => `0:${s.toFixed(1).padStart(4, '0')}`;
function Timeline() {
  const v = V(), o = out(v).clips ? out(v) : out(S.v), D = length(o), pc = x => x / D * 100 + '%'; let s = 0;
  const at = e => { const r = e.currentTarget.getBoundingClientRect(); return Math.max(0, Math.min(D - .01, (e.clientX - r.left) / r.width * D)); };
  return html`<div class="tl"><header><button class="btn fill" style="width:64px" data-tip=${S.play ? 'Pause' : 'Play'} data-key="Space" onClick=${toggle}>${S.play ? 'Pause' : 'Play'}</button><span class="num">${clock(S.t)} <span class="dim">/ ${clock(D)}</span></span>
    <button class="btn" data-tip="Cut the shot in two at the playhead" data-key="S" ...${tryIt('Split here', splitAt)}>Split</button>${clip(S.v) && layerCmds(S.v).slice(1).map(c => html`<button class=${cx('btn', c.bad && 'bad')} data-key=${c.k} data-tip=${c.s} ...${tryIt(c.t, c.do)}>${c.t}</button>`)}</header>
    <div class="lanes"><div class="names"><span /><span>Video</span><span>Graphics</span><span>Voice</span><span>Music</span><span>Captions</span></div>
    <div class="tracks" onMouseMove=${e => S.play || set({ ht: at(e) })} onMouseLeave=${() => set({ ht: null })} onClick=${e => set({ t: at(e) })}>
      <div class="rul num">${Array.from({ length: Math.ceil(D) }, (_, i) => html`<span style=${{ left: pc(i) }}>${i}s</span>`)}</div>
      <div>${o.clips.map(c => { const x = s; s += c.dur; return html`<button key=${c.id} class=${cx('clip vid', v.sel === c.id && 'on')} style=${{ left: pc(x), width: pc(c.dur) }} onClick=${() => set({ v: { ...S.v, sel: c.id } })}>${Array.from({ length: Math.ceil(c.dur * 5) }, (_, i) => html`<img src=${frame(c.src + Math.min(i / 5, c.dur - .1))} alt="" />`)}<b>${c.name}</b></button>`; })}</div>
      <div><div class="clip" style=${{ left: pc(.5), width: pc(2.5), lineHeight: '26px' }}>Caption backdrop</div>${D > 6 && html`<div class="clip" style=${{ left: pc(6), width: pc(D - 6), lineHeight: '26px' }}>End card</div>`}</div>
      <div class="wave">${W1}</div><div class="wave">${W2}</div>
      <div>${o.words.filter(w => w[1] < D).map(w => html`<span class=${cx('word', now() >= w[1] && now() < w[1] + .4 && 'on')} style=${{ left: pc(w[1]), width: pc(.38) }}>${w[0]}</span>`)}</div>
      <div class="ph" style=${{ left: pc(S.t) }} />${S.ht !== null && !S.play && html`<div class="gh num" style=${{ left: pc(S.ht) }}><span>${clock(S.ht)}</span></div>`}
    </div></div></div>`;
}
let last; function tick(n) { if (!S.play) return; const D = length(out(S.v)); if (!D) return set({ play: false }); S.t = (S.t + Math.min(.1, (n - last) / 1000)) % D; last = n; draw(); requestAnimationFrame(tick); }
function toggle() { if (!out(S.v).clips) return; set({ play: !S.play, ht: null }); last = performance.now(); requestAnimationFrame(tick); }
/* ---- the window ---- */
const Bench = () => html`<main class="bench"><aside class="pane a"><${Left} /></aside><div class="mid"><${Stage} /><${Strip} /></div><aside class="pane z"><${Side} /></aside></main>`;

const Start = () => S.link || S.choose || !ready() && !S.skip ? html`<main class="start"><${Connect} big=${true} /></main>` : html`<main class="start"><h1>What are you making?</h1><div class="kinds">${[['Carousel', 'Pages people swipe', 0, 1080, 1350], ['Poster', 'One still image', 1, 1080, 1080], ['Reel', 'Vertical video', 2, 1080, 1920], ['Wide video', 'For YouTube and web', 2, 1920, 1080]].map(([n, s, d, w, h]) => {
    const o = { ...DOC[d], w, h }, b = box({ w, h }, h > 1400 ? 250 : w > 1400 ? 250 : h * .13 + 30); return html`<button class="kind" onClick=${() => { commit('', v => go(v, d)); set({ start: false, open: false }); say('Opened the sample project. A new one would start empty.'); }}><div class="st" style=${b}>${(d ? [0] : [2, 1, 0]).map(p => html`<${Page} o=${o} p=${p} t=${7} />`)}</div><span><b>${n}</b><span class="dim">${s}</span></span></button>`; })}</div>
  <p class="using">${ready() ? html`Using <b>${who()}</b>. Type what you want in the bar above and it makes it.` : 'No AI connected. You can make everything by hand.'}<button class="btn" onClick=${() => set({ choose: true, skip: false })}>${ready() ? 'Change' : 'Connect one'}</button></p>
  <div class="or"><button class="btn fill" onClick=${stub('The folder picker')}>Open a folder</button><button class="btn fill" onClick=${() => set({ start: false })}>Continue Zonda Showcase</button><span class="dim">or drop photos and video here</span></div></main>`;

const ExportBox = () => html`<div class="pop" role="dialog" aria-label="Export"><h4 style="margin:0;padding:12px 12px 6px">Export</h4>${S.v.doc.map((o, d) => html`<label><input type="checkbox" checked=${!!S.pick[d]} onChange=${() => { S.pick[d] = !S.pick[d]; draw(); }} /><span class="cut">${o.name}</span><span class="dim">${o.clips ? 'MP4' : o.pages.length > 1 ? o.pages.length + ' PNG' : 'PNG'}</span></label>`)}
  ${(n => html`<button class="btn main" disabled=${!n} onClick=${() => { set({ exp: false }); say('No files were written. This is a prototype.'); }}>Export ${n} ${n === 1 ? 'file' : 'files'}</button>`)(S.v.doc.reduce((n, o, d) => n + (S.pick[d] ? o.pages.length : 0), 0))}</div>`;
function Top() {
  return html`<header class="top"><div><button class="btn proj" data-tip=${S.start ? '' : 'Switch project'} onClick=${() => S.start || openBar('Projects')}>${S.start ? 'Zonda' : 'Zonda Showcase'}</button>
    ${!S.start && html`<button class="btn hide" disabled=${S.at === 0} data-tip=${'Undo: ' + S.hist[S.at].label} data-key="Ctrl Z" onClick=${() => step(-1)}>Undo</button><button class="btn hide" disabled=${!S.hist[S.at + 1]} data-tip=${'Redo: ' + (S.hist[S.at + 1]?.label || '')} data-key="Ctrl Shift Z" onClick=${() => step(1)}>Redo</button>`}</div>
    <${Bar} />
    <div class="r">${!S.start && html`<button class="btn hide" data-tip="Point at a version to see it" data-key="Ctrl Shift H" onClick=${() => openBar('Versions')}>Versions</button><button class="btn main" data-tip="Save files to share" data-key="Ctrl E" onClick=${() => set({ exp: !S.exp, open: false })}>Export</button>`}</div>${S.exp && html`<${ExportBox} />`}</header>`;
}
const theme = () => document.documentElement.dataset.theme || (matchMedia('(prefers-color-scheme:dark)').matches ? 'dark' : 'light');
const App = () => html`<div class="app work"><${Top} />${S.start ? html`<${Start} />` : html`<${Bench} />`}
  <nav class="proto" aria-label="Prototype controls"><button class=${S.start && 'on'} onClick=${() => set({ start: true, open: false, exp: false, pv: null })}>First run</button><button class=${!S.start && 'on'} onClick=${() => set({ start: false, open: false })}>Open project</button><i />${[['ready', 'AI connected'], ['none', 'No AI yet'], ['out', 'Signed out']].map(([k, t]) => html`<button class=${S.sim === k && 'on'} onClick=${() => simulate(k)}>${t}</button>`)}<i />${['light', 'dark'].map(m => html`<button class=${theme() === m && 'on'} onClick=${() => { document.documentElement.dataset.theme = m; draw(); }}>${m[0].toUpperCase() + m.slice(1)}</button>`)}</nav>
  ${S.toast && html`<div class="toast" role="status">${S.toast}</div>`}</div>`;
function draw() {
  if (S.v.sel !== S.was) { if (S.v.sel) { if (!S.was) S.back = S.tab; S.tab = 'Edit'; } else if (S.tab === 'Edit') S.tab = S.back; S.was = S.v.sel; }
  document.documentElement.dataset.look = theme(); render(html`<${App} />`, $('#app')); }


/* ---- keys, outside clicks, tips ---- */
addEventListener('pointerdown', e => { if (S.open && !e.target.closest('.bar')) shut(); if ((S.skills || S.aim) && !e.target.closest('.say')) set({ skills: false, aim: false }); if (S.exp && !e.target.closest('.pop,.top')) set({ exp: false }); });
addEventListener('keydown', e => {
  const k = e.key.toLowerCase(), mod = e.ctrlKey || e.metaKey, typing = e.target.closest?.('input:not([type=color],[type=range],[type=checkbox]),textarea,[contenteditable]');
  const on = fn => { e.preventDefault(); fn(); };
  if (mod && (k === 'k' && !e.shiftKey || k === 'p' && e.shiftKey)) return on(() => openBar());
  if (mod && k === 'e') return on(() => set({ exp: !S.exp }));
  if (mod && e.shiftKey && k === 'h') return on(() => openBar('Versions'));
  if (typing || S.start) { if (k === '/' && !typing) on(() => openBar()); return; }
  if (mod && k === 'z') return on(() => step(e.shiftKey ? 1 : -1));
  const byKey = K => layerCmds(S.v).find(c => c.k === K);
  if (mod && k === 'd' && byKey('Ctrl D')) return on(() => commit('Duplicate', byKey('Ctrl D').do));
  if (mod || e.altKey) return;
  if (k === '/') on(() => openBar());
  else if (k === ' ' && out(S.v).clips && e.target.tagName !== 'BUTTON') on(toggle);
  else if (k === 's' && out(S.v).clips) commit('Split here', splitAt);
  else if (k === 't' && !out(S.v).clips) commit('Add text', v => newLayer(v, txt('Text', .5, 'New text', 72, 700, 700)));
  else if ((k === 'delete' || k === 'backspace') && byKey('Del')) commit('Delete', byKey('Del').do);
  else if (k === 'escape') { if (S.exp || S.skills || S.aim) set({ exp: false, skills: false, aim: false }); else if (S.v.sel) set({ v: { ...S.v, sel: null } });  }
  else if (k.startsWith('arrow') && lay(S.v)?.x !== undefined) on(() => commit('Nudge', v => { const l = lay(v); if (k === 'arrowleft') l.x -= .005; if (k === 'arrowright') l.x += .005; if (k === 'arrowup') l.y -= .005; if (k === 'arrowdown') l.y += .005; }));
});
let tipT, tipN, tipEl, warm = 0;
const hide = () => { clearTimeout(tipT); if (tipN) { tipN.remove(); tipN = null; warm = Date.now(); } };
addEventListener('mouseover', e => {
  const el = e.target.closest?.('[data-tip],[data-key]'); if (el === tipEl) return; hide(); tipEl = el;
  if (!el?.dataset.tip) return;
  tipT = setTimeout(() => { if (!el.isConnected) return; tipN = document.createElement('div'); tipN.className = 'tip'; tipN.textContent = el.dataset.tip; if (el.dataset.key) { const b = document.createElement('kbd'); b.textContent = el.dataset.key; tipN.append(b); } document.body.append(tipN);
    const r = el.getBoundingClientRect(), t = tipN.getBoundingClientRect(), below = r.bottom + 6 + t.height < innerHeight - 40; tipN.style.left = Math.max(6, Math.min(innerWidth - t.width - 6, r.left + r.width / 2 - t.width / 2)) + 'px'; tipN.style.top = (below ? r.bottom + 6 : r.top - t.height - 6) + 'px'; }, Date.now() - warm < 400 ? 0 : 450);
});
addEventListener('pointerdown', hide, true); addEventListener('keydown', hide, true);
draw();
window.PROTO = { S, set, commit, openBar, point }; // for poking at it from the console
}
