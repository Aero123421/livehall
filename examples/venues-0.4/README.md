# v0.4 までの4会場

クラブ、ライブハウス、ホール、アリーナは、v0.5 で材質を作り直しました（低音の残響が、実在の会場の測定より長かったため。[`docs/VENUES.md`](../../docs/VENUES.md)）。このフォルダは、作り直す前の4会場を会場パックにしたものです。形とPAは v0.5 の同じ名前の会場と同じで、違うのは壁・天井・床・客席の材質だけです。

```bash
B=./target/release/livehall
$B render in.wav out.wav --venue examples/venues-0.4/arena-v04.json
$B render in.wav out.wav --preset club-v04 --venue-dir examples/venues-0.4
$B analyze --venue examples/venues-0.4/hall-v04.json --occupancy 0
```

- id は `club-v04`、`livehouse-v04`、`hall-v04`、`arena-v04` です。
- エンジンは v0.5 のものなので、v0.4.2 のレンダリングと同じ出力にはなりません（PAの調整の測り方と、帯域の合成が変わったため）。
- 立ち見の客は v0.4 までの材質（`audience_standing`）のままです。`--occupancy 0` にすると、その面が下の床になります。
- PAの調整も、いまの会場と同じです。v0.5.1 で既定のサブのレベルが +4 dB から +7 dB になったので、この4つも +7 dB にしてあります（v0.4 の設定値は +4 dB でした。その値で鳴らすなら `--sub-db 4`）。
- 4つとも、いまの会場と同じ形・同じPAで、材質だけが違うことをテストで確かめています。`arena-v04.json` は、v0.3.0 が書き出したアリーナのシーンと同じ会場です（これもテストしています）。
