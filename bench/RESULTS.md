# ratgrep benchmark: readme suite

Generated: 2026-12-20T16:16:21

| Case | Command | Lines | Ours (s) | Ref (s) | Speedup | Status |
|---|---|---|---|---|---|---|
| linux_default | `ratgrep -n -w '[A-Z]+_SUSPEND' .` | 538 | 0.1726 | 0.1960 | 1.14x | ok |
| linux_uuu_tc | `ratgrep -uuu -tc -n -w '[A-Z]+_SUSPEND' .` | 451 | 0.1404 | 0.1445 | 1.03x | ok |
| en_sherlock | `ratgrep -w 'Sherlock [A-Z]\w+' subtitles/en.txt` | 5276 | 5.2663 | 29.4332 | 5.59x | ok |
| en_sherlock_n | `ratgrep -n -w 'Sherlock [A-Z]\w+' subtitles/en.txt` | 5276 | 6.3791 | 30.2668 | 4.75x | ok |
| en_surround | `ratgrep -w '[A-Z]\w+ Sherlock [A-Z]\w+' subtitles/en.txt` | 346 | 6.2567 | 28.8757 | 4.62x | ok |
| en_long | `ratgrep '[A-Za-z]{30}' subtitles/en.txt` | 5501 | 6.4057 | 38.5024 | 6.01x | ok |
| en_the | `ratgrep the subtitles/en.txt` | 63651604 | 12.3158 | 38.8083 | 3.15x | ok |
