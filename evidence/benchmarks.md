# Short HTTP playback comparison

Four alternating pairs per source, Linux mpv 0.42, six seconds per launch. Each cell gives bare mpv followed by Neon. [Raw runs](playback.jsonl) are in table order. Startup measures process launch to the first playback-restart event. Memory is peak process RSS.

| Source | Startup ms | Peak MiB | CPU seconds |
|---|---:|---:|---:|
| 2160p HEVC remux | 241 / 123 | 741 / 538 | 5.52 / 5.05 |
| 716×428 AVC DVD rip | 64 / 73 | 75 / 79 | 0.29 / 0.27 |
| 1080p AVC anime | 78 / 92 | 147 / 154 | 0.93 / 0.92 |

All three origins served byte ranges without strong ETags. We stream-copied the opening ten seconds of each source to a finite MKV without chapters, then replayed each clip via loopback HTTP. No sampled cache pauses. The remux used five decoder threads in Neon and automatic threading in bare mpv. Subtitle selection differed on the remux, so this measures combined behavior. Both players kept the DVD's sole English subtitle over Turkish dialogue.

The low-memory hint and 8 GiB cache profile were simulated. The test used software decoding and null outputs with private, offline Neon settings, the release plugin and real Neon Lua scripts. External assets including ModernZ, thumbfast and shaders were placeholders. These short runs cannot measure sustained throughput, CDN latency, display quality, GPU behavior or the full bundled interface.

Run on Linux with three local samples in the same order after building the release workspace.

```sh
cargo build --workspace --locked --release
python3 scripts/compare_playback.py --low-memory --pairs 4 --seconds 6 remux.mkv dvd.mkv anime.mkv
```

## Direct HTTPS

Four seconds per run, bare mpv first. The remux was repeated once. Same software decode setup as above. Both had an 8 MiB forward and 2 MiB backward demuxer limit to bound traffic. The environment uses a network proxy. Network jitter, server caches and run order can dominate these startup times. No sampled cache pauses in the playback windows.

| Source | Startup seconds | Peak MiB | Dropped frames |
|---|---:|---:|---:|
| 2160p HEVC remux | 16.19 / 14.15 | 717 / 490 | 3 / 0 |
| 2160p HEVC repeat | 17.69 / 13.06 | 716 / 490 | 5 / 0 |
| 716×428 AVC DVD rip | 14.55 / 12.88 | 88 / 92 | 0 / 0 |
| 1080p AVC anime | 15.32 / 14.49 | 155 / 162 | 0 / 0 |

The table and raw sample numbers follow the local replay order. The direct session ran anime, DVD, then remux. To repeat, pipe one HTTPS URL per line from a private source into the command below. The runner stages a temporary playlist and emits numeric sample IDs. Each pair opens each URL twice.

```sh
python3 scripts/compare_playback.py --low-memory --pairs 1 --seconds 4 --https-stdin
```
