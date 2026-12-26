### llama.cpp patched master, -sm layer
| model                          |       size |     params | backend    | ngl |  fa |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | --: | --------------: | -------------------: |
| muse-glimmer 30B Q8_0          |  27.57 GiB |    27.85 B | CUDA       |  99 |   1 |           pp512 |     3335.70 ± 311.00 |
| muse-glimmer 30B Q8_0          |  27.57 GiB |    27.85 B | CUDA       |  99 |   1 |          pp8192 |      4564.74 ± 21.28 |
| muse-glimmer 30B Q8_0          |  27.57 GiB |    27.85 B | CUDA       |  99 |   1 |           tg128 |         29.48 ± 0.01 |
### llama.cpp patched master, single GPU 1 (-sm none -mg 1)
| model                          |       size |     params | backend    | ngl |   main_gpu |     sm |  fa |            test |                  t/s |
| ------------------------------ | ---------: | ---------: | ---------- | --: | ---------: | -----: | --: | --------------: | -------------------: |
| muse-glimmer 30B Q8_0          |  27.57 GiB |    27.85 B | CUDA       |  99 |          1 |   none |   1 |           pp512 |      2587.43 ± 65.98 |
| muse-glimmer 30B Q8_0          |  27.57 GiB |    27.85 B | CUDA       |  99 |          1 |   none |   1 |          pp8192 |      2339.40 ± 21.77 |
| muse-glimmer 30B Q8_0          |  27.57 GiB |    27.85 B | CUDA       |  99 |          1 |   none |   1 |           tg128 |         29.52 ± 0.00 |
