# Blood viewport prototype

A small video player written in [Blood](https://github.com/anomalyco/blood), made to find out whether Zonda could be rebuilt in it. FFmpeg decodes, PipeWire plays the sound, and Blood's `ui` package draws the window. It is a throwaway experiment, not part of Zonda.

It needs x86-64 Linux, a CPU with AVX2, a working Vulkan driver and PipeWire.

```sh
cd prototypes/blood-viewport
./setup.sh                       # downloads and builds into ./.work, nothing system-wide
./run.sh flash-and-beep.mp4      # a white flash and a beep together, once a second
./run.sh /path/to/your-video.mp4
```

If a system package is missing, `setup.sh` stops and names it.

Keys: Space plays and pauses, Left and Right jump one second, F is full screen, Escape quits. You can also drag the bar at the bottom.

## What to look for

- **Sync:** in `flash-and-beep.mp4`, the beep and the flash should land together. Bluetooth headphones add their own delay, so use wired ones or speakers first.
- **Smoothness:** play something at 60 fps with steady camera movement, in a window and full screen.
- **Recovery:** pause, resume, jump around quickly, resize the window and move it to another monitor.

`./run.sh FILE --window-bench 1200` prints frame timings after 1,200 frames.

To remove everything, delete the `.work` folder.

`host.patch` changes Blood's Linux window code, which is MIT licensed, copyright Anomaly.
