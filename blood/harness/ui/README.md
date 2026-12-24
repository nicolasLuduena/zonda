# Driving a window without a screen

Every app built on `apps/probe` can be played by a script and inspected, and compared with the Rust
version. Why it works this way, and how a widget gets its name: [ADR 0006](../../docs/adr/0006-widget-naming-and-probe.md).

```
blood/tools/compare-ui scripts/ui-flows/layers-export.json   # one script on both versions
blood/harness/ui/repeat                                      # 10 runs of the demo must be equal
cd blood && tools/blood build probe_demo.main -o out/probe_demo
out/probe_demo --script harness/ui/scripts/demo.json --snap demo.png --tree demo.json --tree-at mark:menu
```

`compare-ui` builds both versions, which is heavy the first time: put `blood/tools/heavy` before it.
`--help` lists its flags. Until there is an editor it compares with an empty window; then
`--app studio.main` names it. Work files go to `$ZONDA_HARNESS_SCRATCH/ui` (default `~/.cache/zonda/harness/ui`).

## Flags of an app

| Flag | |
|---|---|
| `--script FILE` | the script to play |
| `--snap FILE.png`, `--tree FILE.json` | the picture and the element tree |
| `--at TIME` | when to take them; one second after the script if left out |
| `--tree-at T1,T2` | trees at these times too, as `FILE.0.json`, `FILE.1.json` |
| `--out DIR` | every frame, as `frame_0000.png` and on, up to the mark `end` or one second after the script |
| `--fps N` (60), `--scale 1\|2` (2) | frames per second, pixels per point |
| `--realtime` | takes each frame when the real clock gets there, for what a daemon has to do in between |
| `--settle` | up to three more layouts before saving |
| `--size WxH` | the window in points; not in Rust |
| `--keep-going` | a step whose element is missing becomes a warning in the tree; not in Rust |

A time is in seconds, or `mark:NAME`, `mark:NAME+0.2`. The app gets every other argument, and all after `--`.
The exit status is 1 when a script can't be played to its end or a file can't be saved.

## Scripts

The format of `scripts/ui-flows/`: a list of events with a time `t`, and where they act: `key` (a
name) or `x` and `y`. Without `type` an event is a tap.

| `type` | Fields |
|---|---|
| `tap`, `click` | `hold` |
| `move`, `down`, `up` | |
| `drag` | `dur`, and `dx` and `dy` or `to` (a name) |
| `type` | `text`, `every` |
| `key` | `name`, `shift`, `ctrl`, `alt`, `logo`, `cmd` |
| `wheel` | `dx`, `dy` (which way the content moves), `phase`, `precise` |
| `mark` | `name` |

`wait_s` waits for an element to appear; `note` is a comment. Everything else that Rust knows (`scroll`,
`resize`, `rotate`, `paste`, `focus_key`, double clicks, other buttons, a wheel with modifiers) is
refused with a message. Add it in `apps/probe/script.blood` when a flow needs it.

## Use it in an app

```
Dep { name: "probe", allow_ffi: true, caps: [.Stdio, .Env, .Fs, .Clock] }
```

`apps/probe_demo/main.blood` shows `main`, `view.blood` the names. A unit test drives the app in memory:

```
let s = probe.Stage.open(Demo.new(), 480.0, 360.0)
s.play("[{\"key\": \"btn-more\"}]")?
assert s.get("menu-add")?.text == .Some("Add a layer")
```

## What `compare-ui` reports

By name: `missing`, `extra`, `renamed`, `moved`, `resized`, `clipped`, `reordered`, `parent`, `role`, `text`,
`label`, `help`, `description`, `opacity`, `state`; and `window` and `warning`. Before the list it says
which tolerances applied, how many numbers they covered, how many elements have no name, and which fields of a tree it
doesn't compare. Colours, corners and text styles are among those: look at the pictures.

An intended difference goes to `accepted/FLOW.json` in this folder, or the file after `--accept`:

```
[{"kind": "extra", "name": "btn-new-thing", "why": "Rust has no such button; see ADR 0012"}]
```

It is still printed, with the reason, and it fails once the difference is gone.
