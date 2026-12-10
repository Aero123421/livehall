/* Another PA in the same venue: list the rigs, switch, and compare. */
#include "livehall.h"
#include <stdio.h>
#include <string.h>

static double energy(lh_engine *e) {
    static float in[4800], l[4800], r[4800];
    double sum = 0.0;
    lh_reset(e);
    for (int k = 0; k < 10; k++) {
        for (int i = 0; i < 4800; i++) in[i] = (k == 0 && i == 0) ? 1.0f : 0.0f;
        lh_process(e, in, in, l, r, 4800);
        for (int i = 0; i < 4800; i++) sum += (double)l[i] * l[i] + (double)r[i] * r[i];
    }
    return sum;
}

int main(void) {
    char err[256], notes[512];
    char *rigs = lh_rigs_json();
    printf("lh_rigs_json: %zu bytes, starts %.60s...\n", strlen(rigs), rigs);
    lh_string_free(rigs);

    lh_engine *e = lh_create(48000.0, "hall", err, sizeof err);
    if (!e) { fprintf(stderr, "%s\n", err); return 1; }
    lh_set_offline(e, 1); /* changes are heard when the call returns */
    lh_set_seat(e, "back");
    double own = energy(e);

    /* A large system in a hall that has no use for all of it. */
    int rc = lh_set_rig(e, "touring-large", notes, sizeof notes);
    printf("touring-large: rc %d, notes: %s\n", rc, notes);
    double large = energy(e);

    /* A rig of one's own, as a rig pack. */
    const char *mine =
        "{\"format\":\"livehall-rig\",\"version\":1,\"id\":\"mine\",\"title\":\"Mine\","
        "\"rig\":{\"mains\":{\"cabinet\":\"point-12\"},"
        "\"subs\":{\"arrangement\":\"stacks\",\"positions\":1}}}";
    rc |= lh_set_rig(e, mine, notes, sizeof notes);
    double small = energy(e);
    printf("energy of the impulse response in the last row: own rig %.4f, touring-large %.4f, mine %.4f\n",
           own, large, small);

    /* An unknown rig changes nothing and says why. */
    int bad = lh_set_rig(e, "no-such-rig", notes, sizeof notes);
    printf("no-such-rig: rc %d (%s)\n", bad, notes);
    lh_destroy(e);
    return (rc == 0 && bad != 0 && own > 0.0 && large != own && small != large) ? 0 : 1;
}
