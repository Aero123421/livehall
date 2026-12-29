/*
 * livehall — live-venue PA auralisation engine, C API.
 *
 * Threading:
 *   - lh_process(): one audio thread at a time; real-time safe (no allocation,
 *     no locks that can block, no system calls). A concurrent second caller
 *     receives LH_ERR_BUSY and silence.
 *   - every other function: any thread, concurrently. Scene changes are
 *     simulated on a background thread and cross-faded in without clicks.
 *
 * Coordinates (metres): x = to the audience's right, y = from the stage wall
 * towards the back of the room, z = up. Yaw in degrees, 0 = facing the stage,
 * positive = turned to the right.
 */
#ifndef LIVEHALL_H
#define LIVEHALL_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define LH_OK 0
#define LH_ERR_NULL (-1)
#define LH_ERR_INVALID (-2)
#define LH_ERR_BUSY (-3)
#define LH_ERR_PANIC (-4)

#define LH_RECEIVER_BINAURAL 0
#define LH_RECEIVER_STEREO 1
#define LH_RECEIVER_OMNI 2

#define LH_QUALITY_DRAFT 0
#define LH_QUALITY_STANDARD 1
#define LH_QUALITY_HIGH 2

typedef struct LhEngine lh_engine;

/* Library version string ("0.1.0"). */
const char *lh_version(void);

/* Create from a built-in venue: "club", "hall", "arena", "dome", "outdoor",
 * "livehouse", ... (lh_venues_json lists them all; NULL = "arena"). Blocks
 * until the first impulse response is ready (about a second).
 * Returns NULL on failure and writes a message into err (may be NULL). */
lh_engine *lh_create(double sample_rate, const char *preset, char *err, size_t err_len);

/* Create from a scene JSON document (see `livehall scene --preset club`). */
lh_engine *lh_create_json(double sample_rate, const char *scene_json, char *err, size_t err_len);

void lh_destroy(lh_engine *e);

/* Audio thread. Buffers hold `frames` samples. In-place processing is
 * allowed (any of the four pointers may be equal). */
int lh_process(lh_engine *e, const float *in_l, const float *in_r, float *out_l, float *out_r,
               uint32_t frames);

/* Output latency in samples (look-ahead of the safety limiter, 64).
 *
 * The limiter is a safety net, not a level control. A finished, loud piece
 * of music often leaves a venue above full scale: at the mixing position
 * mostly with single peaks, near the stage of a big venue most of the
 * time. Since 0.4.2 the limiter holds its gain for 25 ms (no ripple on a
 * bass note) and lets go in two stages: within 80 ms after a single peak,
 * and with 3 s for the part of the reduction that has lasted (handed over
 * with a time constant of 1 s). It colours the sound less than before
 * while it works, but it still does, and the place to set the level is
 * before it: watch gain_reduction_db of lh_meters and turn the output
 * gain down. */
uint32_t lh_latency(const lh_engine *e);

/* Scene changes (return LH_OK or LH_ERR_INVALID; invalid changes are
 * rejected and the current sound is kept). */
int lh_set_listener(lh_engine *e, double x, double y, double z, double yaw_deg);
int lh_set_seat(lh_engine *e, const char *seat); /* front foh middle back side stands */
int lh_set_preset(lh_engine *e, const char *preset);
int lh_set_receiver(lh_engine *e, int receiver);
int lh_set_mix(lh_engine *e, double direct_db, double reflections_db, double late_db);
int lh_set_quality(lh_engine *e, int quality);
int lh_set_scene_json(lh_engine *e, const char *scene_json, char *err, size_t err_len);

/* Real-time safe, smoothed output gain. For the audio thread use this
 * dedicated atomic setter. General parameter edits run on the control thread. */
void lh_set_master_gain_db(lh_engine *e, float db);

/* Wait until the latest change has been simulated: 1 = done, 0 = timeout. */
int lh_wait(lh_engine *e, uint32_t timeout_ms);
/* 1 if the audio output already reflects the latest change. */
int lh_is_current(const lh_engine *e);

/* JSON strings; free with lh_string_free. */
char *lh_scene_json(const lh_engine *e);
char *lh_info_json(const lh_engine *e);
void lh_string_free(char *s);

/* Error of the latest background simulation: 1 = error copied, 0 = none. */
int lh_last_error(const lh_engine *e, char *buf, size_t len);

/* ------------------------------------------------------------------------
 * Channel layouts, plug-in support, venue packs (LH_ABI_VERSION 2)
 * ------------------------------------------------------------------------ */

/* Changes when existing functions change incompatibly. */
#define LH_ABI_VERSION 2u
uint32_t lh_abi_version(void);

#define LH_IN_MONO 0       /* one channel, sent to both sides of the PA      */
#define LH_IN_STEREO 1     /* left, right; the subs get their sum            */
#define LH_IN_STEREO_SUB 2 /* left, right, separate subwoofer send           */

#define LH_OUT_RECEIVER 0   /* the 2 channels of the scene's receiver         */
#define LH_OUT_MONO 1       /* one omnidirectional microphone                 */
#define LH_OUT_AMBISONICS 2 /* first order, 4 channels, AmbiX (W, Y, Z, X)    */

/* Create with explicit layouts. `venue`: a venue id (see lh_venues_json;
 * NULL = "arena") or JSON: a scene, a saved state (restored completely) or a
 * venue pack. `limiter` != 0 adds the output limiter and its look-ahead as
 * latency. */
lh_engine *lh_create_ex(double sample_rate, const char *venue, int inputs,
                        int outputs, int limiter, char *err, size_t err_len);

uint32_t lh_input_channels(const lh_engine *e);
uint32_t lh_output_channels(const lh_engine *e);

/* Process any layout (audio thread; real-time safe). A NULL input channel is
 * silence. Inputs may alias outputs; two outputs must be different buffers. */
int lh_process_multi(lh_engine *e, const float *const *inputs, uint32_t n_in,
                     float *const *outputs, uint32_t n_out, uint32_t frames);

/* What a plug-in host asks for. lh_latency() is constant for the life of the
 * engine; lh_tail() covers both the response and the dry path. */
uint64_t lh_tail(const lh_engine *e);
int lh_reset(lh_engine *e);                /* any thread; applied in the next block */
int lh_set_offline(lh_engine *e, int offline); /* changes block until simulated */

/* Automatable parameters. Ids are 0 … lh_param_count() − 1 and never change
 * meaning; new parameters are appended. Values are plain (dB, %, °, …). */
typedef struct {
    uint32_t id;
    const char *key;   /* stable identifier, e.g. "output_gain"              */
    const char *name;  /* display name                                       */
    const char *unit;
    double min, max, default_value;
    int stepped;       /* != 0: on/off                                       */
    int cost;          /* 0 no simulation, 1 ~0.1 s, 2 ~0.3 s, 3 ~1 s to be heard */
} lh_param_info_t;

uint32_t lh_param_count(void);
int lh_param_info(uint32_t id, lh_param_info_t *out);
int lh_set_param(lh_engine *e, uint32_t id, double value);
double lh_get_param(const lh_engine *e, uint32_t id);  /* NaN if unknown */
int lh_param_text(uint32_t id, double value, char *buf, size_t len);

/* The complete state as JSON for a session file; free with lh_string_free.
 * States of older versions load, and so do a plain scene and a venue pack;
 * on error nothing changes. */
char *lh_state_json(const lh_engine *e);
int lh_set_state_json(lh_engine *e, const char *json);

/* Meters since the previous call: peak[4] (linear) and the limiter's
 * strongest gain reduction in dB (<= 0). Either pointer may be NULL. */
int lh_meters(const lh_engine *e, float *peak, float *gain_reduction_db);

/* Built-in venues as a JSON array of {"id", "title"}; free with
 * lh_string_free. */
char *lh_venues_json(void);

/* ------------------------------------------------------------------------
 * PA rigs (since 0.4.0; check lh_version)
 * ------------------------------------------------------------------------ */

/* Built-in PA rigs as a JSON array of {"id", "title", "description"}, and the
 * cabinet models a rig can use as an array of {"id", "description", "model"};
 * free with lh_string_free. */
char *lh_rigs_json(void);
char *lh_cabinets_json(void);

/* Replace the PA by another rig, fitted to the current venue. `rig`: a rig id
 * (see lh_rigs_json) or a rig pack (JSON). `notes` (may be NULL) receives what
 * the design left out because the venue has no use or no room for it, one
 * note per line - or, on error, the reason. It always holds a terminated
 * UTF-8 string when the function returns (empty if there is nothing to say;
 * a text that does not fit is cut between two characters). On error nothing
 * changes.
 * The rig brings its own system tuning: the parameter "sub tuning" has the
 * rig's value afterwards - read it again if you display it.
 * Switching the venue (lh_set_preset) brings back that venue's own rig. */
int lh_set_rig(lh_engine *e, const char *rig, char *notes, size_t notes_len);

#ifdef __cplusplus
}
#endif

#endif /* LIVEHALL_H */
