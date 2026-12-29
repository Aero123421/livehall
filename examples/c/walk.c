/* Walk from the front row to the back of an arena while pink-ish noise plays,
 * using the C API. Writes walk.raw (interleaved float32 stereo, 48 kHz).
 *
 *   cargo build --release -p livehall-ffi
 *   cc -O2 examples/c/walk.c -Icrates/livehall-ffi/include \
 *      -Ltarget/release -llivehall_c -Wl,-rpath,$PWD/target/release -o walk
 *   ./walk
 */
#include "livehall.h"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

#define FS 48000.0
#define BLOCK 256

int main(void) {
    char err[256];
    lh_engine *e = lh_create(FS, "arena", err, sizeof err);
    if (!e) {
        fprintf(stderr, "create failed: %s\n", err);
        return 1;
    }
    printf("livehall %s, latency %u samples\n", lh_version(), lh_latency(e));

    FILE *f = fopen("walk.raw", "wb");
    float in[BLOCK], out_l[BLOCK], out_r[BLOCK], inter[2 * BLOCK];
    unsigned seed = 1;
    float b0 = 0, b1 = 0, b2 = 0;
    int blocks = (int)(8.0 * FS / BLOCK);
    for (int b = 0; b < blocks; b++) {
        /* every second, step 9 m further back */
        if (b % (int)(FS / BLOCK) == 0) {
            double y = 22.0 + 9.0 * (b / (int)(FS / BLOCK));
            if (lh_set_listener(e, 0.5, y, 1.6, 0.0) != LH_OK) fprintf(stderr, "rejected y=%.1f\n", y);
        }
        for (int i = 0; i < BLOCK; i++) {
            seed = seed * 1664525u + 1013904223u;
            float w = ((seed >> 8) / 16777216.0f - 0.5f);
            b0 = 0.99765f * b0 + w * 0.0990460f; /* Paul Kellet's pink filter (economy) */
            b1 = 0.96300f * b1 + w * 0.2965164f;
            b2 = 0.57000f * b2 + w * 1.0526913f;
            in[i] = 0.2f * (b0 + b1 + b2 + w * 0.1848f);
        }
        if (lh_process(e, in, in, out_l, out_r, BLOCK) != LH_OK) return 2;
        for (int i = 0; i < BLOCK; i++) {
            inter[2 * i] = out_l[i];
            inter[2 * i + 1] = out_r[i];
        }
        if (f) fwrite(inter, sizeof(float), 2 * BLOCK, f);
    }
    if (f) fclose(f);
    char *info = lh_info_json(e);
    if (info) {
        printf("last simulation: %.200s...\n", info);
        lh_string_free(info);
    }
    lh_destroy(e);
    printf("ok\n");
    return 0;
}
