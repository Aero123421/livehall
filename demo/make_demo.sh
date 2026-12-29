#!/bin/sh
# Regenerates everything in demo/ (audio, coverage maps, plots).
# Usage: sh demo/make_demo.sh        (from the repository root, after `cargo build --release`)
# Needs: rsvg-convert for the PNG maps, python3 with numpy/scipy/matplotlib for the plots.
set -e
B=./target/release/livehall
A=demo/audio
M=demo/maps
mkdir -p $A $M demo/plots

[ -f $A/00_dry.wav ] || $B demo-signal $A/00_dry.wav --seconds 10
r() { out=$1; shift; $B render $A/00_dry.wav "$A/$out" --bits 16 "$@"; }

r 01_club_foh.wav                             --preset club
r 02_club_foh_geometric_bass.wav              --preset club --geometric-bass
r 03_hall_foh.wav                             --preset hall
r 04_arena_foh.wav                            --preset arena
r 05_arena_stands.wav                         --preset arena --seat stands
r 06_dome_foh.wav                             --preset dome
r 07_dome_rear_floor_with_delay_towers.wav    --preset dome --pos 18,128,1.6
r 08_dome_rear_floor_without_delay_towers.wav --preset dome --pos 18,128,1.6 --no-towers
r 09_outdoor_foh.wav                          --preset outdoor
$B walk $A/00_dry.wav $A/10_arena_walk_front_to_back.wav --preset arena --from front --to back --bits 16
r 11_hall_foh_speakers_ortf.wav               --preset hall --mode stereo
r 12_club_front_head_turned_left.wav          --preset club --seat front --yaw -60
# venues that exist only as data (crates/livehall-acoustics/venues/*.json)
r 13_livehouse_foh.wav                        --preset livehouse
r 14_theater_foh.wav                          --preset theater
r 15_church_foh.wav                           --preset church
r 16_stadium_foh.wav                          --preset stadium

# other PA rigs in the same venues (--rig), on a shorter excerpt
[ -f $A/00_dry_short.wav ] || $B demo-signal $A/00_dry_short.wav --seconds 8
s() { out=$1; shift; $B render $A/00_dry_short.wav "$A/$out" --bits 16 "$@"; }
s 17_hall_back_point_source_rig.wav           --preset hall --seat back --rig point-source
s 18_hall_back_touring_rig.wav                --preset hall --seat back --rig touring
s 19_arena_beside_stage_own_rig.wav           --preset arena --pos -30,8,8.3
s 20_arena_beside_stage_arena_270_rig.wav     --preset arena --pos -30,8,8.3 --rig arena-270

# a track as loud as a commercial master near the stage of an arena, where its
# rendering peaks far above full scale, and the three things that can be done about it
[ -f $A/00_dry_loud.wav ] || $B demo-signal $A/00_dry_loud.wav --seconds 10 --loud
l() { out=$1; shift; $B render $A/00_dry_loud.wav "$A/$out" --bits 16 --preset arena --seat front "$@"; }
l 21_arena_front_loud_turned_down.wav
l 22_arena_front_loud_limiter.wav             --limiter
l 23_arena_front_loud_limiter_of_0_4_1.wav    --old-limiter

# --- added in 0.5 ---
# the eight venues that came with 0.5 (data only), on the short excerpt
s 24_jazz_club_foh.wav                        --preset jazz-club
s 25_gym_foh.wav                              --preset gym
s 26_concert_hall_foh.wav                     --preset concert-hall
s 27_warehouse_foh.wav                        --preset warehouse
s 28_octagon_foh.wav                          --preset octagon
s 29_expo_foh.wav                             --preset expo
s 30_tent_foh.wav                             --preset tent
s 31_amphitheatre_foh.wav                     --preset amphitheatre
# the same warehouse before the doors open
s 32_warehouse_foh_empty.wav                  --preset warehouse --occupancy 0
# the arena and the club as they were built up to 0.4 (longer bass reverberation), in today's engine:
# compare with 04 and 01
r 33_arena_foh_venue_of_0_4.wav               --venue examples/venues-0.4/arena-v04.json
r 34_club_foh_venue_of_0_4.wav                --venue examples/venues-0.4/club-v04.json
# the church with columns down the nave instead of two hangs at the front: compare with 15
r 35_church_foh_distributed_rig.wav           --preset church --rig distributed
# the loud track once more: the whole file down until 3 dB over the ceiling, the limiter for the rest
l 36_arena_front_loud_limit_top_3.wav         --limit-top 3

# The same track and seat as in 14, in a large-screen cinema
r 37_cinema_foh.wav                           --preset cinema

for spec in hall:point-source:4000 hall:touring:4000 arena:touring-large:4000 arena:arena-270:1000 arena:frontal-5:1000 \
            church:distributed:2000 expo:arena-delays:2000; do
  p=${spec%%:*}; rest=${spec#*:}; g=${rest%%:*}; f=${rest##*:}
  $B map --preset $p --rig $g --band $f --out $M/${p}_${g}_${f}Hz.svg
  if command -v rsvg-convert >/dev/null; then rsvg-convert -w 1100 $M/${p}_${g}_${f}Hz.svg -o $M/${p}_${g}_${f}Hz.png; fi
done

for spec in club:4000 hall:1000 arena:1000 arena:4000 dome:1000 outdoor:1000; do
  p=${spec%%:*}; f=${spec##*:}
  $B map --preset $p --band $f --out $M/${p}_${f}Hz.svg
  if command -v rsvg-convert >/dev/null; then rsvg-convert -w 1100 $M/${p}_${f}Hz.svg -o $M/${p}_${f}Hz.png; fi
done

if command -v python3 >/dev/null; then python3 demo/make_plots.py; fi
