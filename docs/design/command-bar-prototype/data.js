// The demo project of scripts/demo-project.sh. x, y are fractions of the page; sizes are for a 1080 short side.
const txt = (name, y, text, size, weight = 400, w = 840, color = '#f8fafc', more = {}) => ({ id: name.toLowerCase().replace(/\W+/g, '-'), name, type: 'text', x: .5, y, w, text, size, weight, color, align: 'center', opacity: 1, ...more });
const pic = (name, src) => ({ id: name.toLowerCase().replace(/\W+/g, '-'), name, type: 'bg', src, locked: true, opacity: 1 });
const mark = (y, w) => ({ id: 'brand-mark', name: 'Brand mark', type: 'img', src: 'brand-mark.png', x: .5, y, w, opacity: 1 });
const ORANGE = '#f4a261', WHITE = '#f8fafc';
const DOC = [
  { id: 'carousel', name: 'Launch Carousel', kind: 'Carousel', w: 1080, h: 1350, copy: 'One Project. Every format.\n\nSave this carousel for your next launch, and share it with the person who still exports every size by hand.\n\n#localfirst #carousel #madewithzonda', pages: [
    { id: 'cover', name: 'Cover', layers: [pic('Background', 'hero-gradient.jpg'), mark(.244, 240), txt('Headline', .519, 'One Project. Every format.', 108, 700, 900), txt('Subhead', .711, 'Carousels, reels and posters from a single local workspace.', 46, 400, 800), txt('Swipe cue', .889, 'Swipe to see how it works', 36, 700, 800, ORANGE)] },
    { id: 'steps', name: 'How it works', layers: [pic('Background', 'pattern-grid.jpg'), txt('Heading', .178, 'How it works', 92, 700, 900), txt('Step 1', .37, '1. Import once. Your source files are never touched.', 46), txt('Step 2', .548, '2. Compose. Pages, layers and timelines share one project.', 46), txt('Step 3', .726, '3. Export. PNG, PDF and MP4 from the same document.', 46), mark(.911, 96)] },
    { id: 'cta', name: 'Call to action', layers: [pic('Background', 'hero-gradient.jpg'), txt('Headline', .348, 'Open it. Change it. Undo it.', 96, 700, 900), txt('Body', .593, 'Every edit can be undone, and every version is one click away.', 44, 400, 800), txt('Call to action', .77, 'Save this carousel for your next launch', 40, 700, 860, ORANGE), mark(.896, 120)] }] },
  { id: 'poster', name: 'Launch Poster', kind: 'Poster', w: 1080, h: 1080, copy: 'A local-first creative studio.\n\nOne project, three outputs, all on your machine.', pages: [
    { id: 'poster', name: 'Poster', layers: [pic('Background', 'poster-sunset.jpg'), mark(.278, 300), txt('Headline', .565, 'Zonda Showcase', 100, 700, 960), txt('Tagline', .713, 'A local-first creative studio', 50, 400, 900), txt('Footer', .88, 'One Project. Three Deliverables.', 36, 700, 900, ORANGE)] }] },
  { id: 'reel', name: 'Launch Reel', kind: 'Reel', w: 1080, h: 1920, copy: 'Design once, ship every format.\n\nCarousels, reels and posters. All on your machine.', pages: [{ id: 'reel', name: 'Reel', layers: [] }],
    clips: [{ id: 'shot-1', name: 'Hook', src: 0, dur: 3 }, { id: 'shot-2', name: 'Formats', src: 3, dur: 3 }, { id: 'shot-3', name: 'Payoff', src: 6, dur: 3 }],
    words: [['Design', .4], ['once,', .8], ['ship', 1.2], ['every', 1.6], ['format.', 2], ['Carousels,', 2.8], ['reels,', 3.2], ['and', 3.6], ['posters.', 4], ['Cut', 4.8], ['video', 5.2], ['by', 5.6], ['editing', 6], ['text.', 6.4], ['All', 7.2], ['on', 7.6], ['your', 8], ['machine.', 8.4]] },
];
const SIZES = [['Feed portrait', '4:5', 1080, 1350], ['Square', '1:1', 1080, 1080], ['Vertical', '9:16', 1080, 1920], ['Widescreen', '16:9', 1920, 1080]];

// The two kits that came with Zonda (zonda.brand.studio-ember and cobalt-signal). The project keeps its own copy of the one in use.
const KITS = [
  { id: 'ember', name: 'Studio Ember', from: 'Comes with Zonda', colors: { Primary: '#e62d3a', Accent: ORANGE, Secondary: '#1d3557', Text: WHITE, Surface: '#1a222c', Background: '#0f1419' }, fonts: { Headings: 'Liberation Sans', Text: 'Liberation Sans' }, logo: 'brand-mark.png', voice: 'Bold, tactile, and direct. Lead with the creative outcome, keep sentences crisp, and avoid filler.' },
  { id: 'cobalt', name: 'Cobalt Signal', from: 'Comes with Zonda', colors: { Primary: '#1e58f5', Accent: '#38bdf8', Secondary: '#10b981', Text: '#f1f5f9', Surface: '#162033', Background: '#0b1120' }, fonts: { Headings: 'Liberation Serif', Text: 'Liberation Sans' }, logo: 'cobalt-mark.svg', voice: 'Clear, analytical, and forward-looking. Emphasize precision, measurable proof, and calm authority.' },
];
DOC[0].kit = structuredClone(KITS[0]);
