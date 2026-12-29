/* Compile-check of the header from C and a short multi-channel run. */
#include "livehall.h"
#include <stdio.h>
#include <string.h>
int main(void) {
    char err[256];
    lh_engine *e = lh_create_ex(44100.0, "theater", LH_IN_STEREO_SUB, LH_OUT_AMBISONICS, 1, err, sizeof err);
    if (!e) { fprintf(stderr, "%s\n", err); return 1; }
    static float l[512], r[512], s[512], w[512], y[512], z[512], x[512];
    for (int i = 0; i < 512; i++) { l[i] = r[i] = (float)((i * 7) % 13) / 13.0f - 0.5f; s[i] = l[i]; }
    const float *ins[3] = { l, r, s };
    float *outs[4] = { w, y, z, x };
    int rc = 0;
    for (int k = 0; k < 20; k++) rc |= lh_process_multi(e, ins, 3, outs, 4, 512);
    lh_param_info_t info;
    lh_param_info(4, &info);
    lh_set_param(e, 4, 0.8);
    float peak[4], gr;
    lh_meters(e, peak, &gr);
    char *state = lh_state_json(e);
    printf("abi %u, %u in, %u out, latency %u, tail %llu, param 4 = %s (%s), peak W %.3f, state %zu bytes, rc %d\n",
           lh_abi_version(), lh_input_channels(e), lh_output_channels(e), lh_latency(e),
           (unsigned long long)lh_tail(e), info.key, info.name, peak[0], strlen(state), rc);
    lh_string_free(state);
    lh_destroy(e);
    return rc;
}
