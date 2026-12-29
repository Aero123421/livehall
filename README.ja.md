<div align="center">

# livehall

**ライブ会場のPAを、物理計算で耳まで届ける。Rust製の音響シミュレーション＋遅延ゼロのリアルタイム畳み込みエンジン。**

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.77%2B-orange.svg?logo=rust)](Cargo.toml)
[![CI](https://github.com/Aero123421/livehall/actions/workflows/ci.yml/badge.svg)](https://github.com/Aero123421/livehall/actions/workflows/ci.yml)

[English](README.md) | **日本語**

</div>

---

## livehall とは？

**livehall** は、80席のジャズクラブから6万人規模のスタジアムまで、ライブ会場の PA システムが客席でどのように聴こえるかを物理計算で再現し、リアルタイムまたはオフラインで音声をレンダリングする音響エンジンです。

一般的なリバーブのパラメータをツマミで調整するのではなく、面ごとの材質や客の入りを設定した3Dの会場にラインアレイ・サブウーファー・フロントフィル・ディレイタワーを配置します。裏の計算スレッドでインパルス応答（IR）を合成し、**メモリ確保なし・ロックフリー**の音声スレッドへシームレスに受け渡します。畳み込みによる遅延は**ゼロ**です。

### 主な特徴

- **ハイブリッド物理音響モデル（`f64`、`#![forbid(unsafe_code)]`）**
  - **直接音・初期反射**: 全ユニットの位相込み合算と厳密な鏡像法（直方体は Allen & Berkley 格子、傾斜スタンドや屋根付き会場は Borish の一般凸多面体アルゴリズム）。反射点ごとの材質吸音と ISO 9613-1 空気吸収を適用。
  - **低域の波動モード**: 小さい密閉会場の低域は固有モードの和（Morse & Bolt）で計算し、幾何音響と自然に接続。
  - **後期残響**: パワーバルーンを重点サンプリングしたレイトレーシング（diffuse rain＋個体数制御）から、受音方式の拡散音場コヒーレンスを再現した決定的な STFT ノイズを生成。
- **実践的なコンサート PA モデリング**
  - **12機種のスピーカーカタログ**（ラインアレイ、コンスタントカーブ、ポイントソース、フィル、コラム。サブウーファーは単極音源の配列として別にモデル化）と **18種類の PA リグ**（ツーリング用ラインアレイ、フロンタル 3〜9 ハング、270°ハング、カーディオイド／エンドファイア／アークディレイ・サブ列、フロントフィル、ディレイタワー、分散コラムなど）。
  - 客席断面に沿ったスプレー角の自動設計、到達時間・位相合わせ、アレイプロセッシング、FOH 基準の EQ・サブレベル自動校正を搭載。
- **18種類の同梱会場＋JSONパック対応**
  - `jazz-club`・`livehouse`・`club` から `cinema`・`concert-hall`・`church`・`warehouse`・`arena`・`dome`・`stadium`・`outdoor` まで収録。客の入り（`--occupancy 0.0〜1.0`）も連続的に変更可能。
- **遅延ゼロの畳み込みによるリアルタイム処理**
  - 非一様分割畳み込み（直接型 FIR＋UPOLS）で、48 kHz・ブロック128 の音声処理は **1コアの 1〜3% 程度**（2 vCPU のクラウドVMで計測）。会場内を歩いたり顔を向けたりしてもクリックなしで IR をクロスフェード。
  - 畳み込み自体の遅延はゼロです。既定で有効な出力リミッタを使う場合だけ、先読みの 64 サンプル（48 kHz で 1.3 ms。`latency_samples()` が返す値）が遅延になります。`EngineConfig::new(fs).without_limiter()` で遅延ゼロにできます。
- **柔軟な入出力と他言語バインディング**
  - **入力**: `mono` / `stereo` / `stereo+sub`（3ch）。
  - **出力**: `binaural`（剛体球頭部＋耳介構造モデル、拡散音場等化済み）、ステレオマイク（`ortf` / `xy` / `ab` / `blumlein` / `omni`）、`mono`、**1次アンビソニクス**（4ch）。
  - **Rust ライブラリ**、**CLI ツール**、**C99 ABI**（`liblivehall_c`、C / Python `ctypes` サンプル同梱）として利用可能。

---

## シミュレーション結果の例

<table>
  <tr>
    <td align="center"><b>直接音カバレッジ — アリーナ（4 kHz）</b></td>
    <td align="center"><b>直接音カバレッジ — ドーム（1 kHz、青点＝ディレイタワー）</b></td>
  </tr>
  <tr>
    <td><img src="demo/maps/arena_4000Hz.png" alt="アリーナ 4 kHz カバレッジマップ" width="100%"/></td>
    <td><img src="demo/maps/dome_1000Hz.png" alt="ドーム 1 kHz カバレッジマップ" width="100%"/></td>
  </tr>
  <tr>
    <td align="center"><b>クラブの低域：固有モード解 vs 幾何音響</b></td>
    <td align="center"><b>各会場の減衰曲線（500 Hz）</b></td>
  </tr>
  <tr>
    <td><img src="demo/plots/club_bass.png" alt="クラブ低域のモード解と幾何音響の比較" width="100%"/></td>
    <td><img src="demo/plots/decay_500Hz.png" alt="各会場の 500 Hz 減衰曲線" width="100%"/></td>
  </tr>
</table>

---

## インストールとクイックスタート

> 映画館（`cinema`）は **v0.6.1 以降**で使えます。新しい WAV 仕様と `--split` は **v0.6.0 以降**で使えます。インストーラーは既定で最新の公開版を取得します。macOS / Linux 用の `install.sh` は、チェックサムと起動を確認してから既存の CLI を置き換えます。

### ワンコマンドで CLI をインストール（macOS / Linux / Windows）

Rust 環境不要で、[GitHub Releases](https://github.com/Aero123421/livehall/releases) から OS に合ったバイナリを取得し、SHA-256 を検証して配置します：

**macOS / Linux:**
```bash
curl -fsSL https://raw.githubusercontent.com/Aero123421/livehall/main/install.sh | sh
```

**Windows (PowerShell):**
```powershell
irm https://raw.githubusercontent.com/Aero123421/livehall/main/install.ps1 | iex
```

*（任意オプション：`LIVEHALL_VERSION=v0.6.1`、`LIVEHALL_INSTALL_DIR=/path/to/bin`）*

### ビルド済みバイナリ（CLI・C/C++ ライブラリ）

手動ダウンロード用のアーカイブも [GitHub Releases](https://github.com/Aero123421/livehall/releases) に置いています：

- **CLI（`livehall`）**: macOS（Apple Silicon / Intel）、Linux（x86_64 / ARM64）、Windows（x86_64）
- **C / C++ ライブラリ（`liblivehall_c`）**: 共有・静的ライブラリ ＋ `include/livehall.h`（macOS / Linux / Windows）

Linux 版は **glibc 2.28 以降**で動きます（RHEL / AlmaLinux 8、Debian 10、Ubuntu 20.04 以降）。v0.5.1 から、`manylinux_2_28` のイメージの中でビルドし、できたアーカイブを素の AlmaLinux 8 で起動してレンダリングできることを確かめてから公開しています。v0.5.0 の x86_64 Linux 版は glibc 2.43 を要求し、Debian 13 や Ubuntu 24.04 などでは起動しません（[Issue #1](https://github.com/Aero123421/livehall/issues/1)）。v0.5.1 以降を使ってください。それより古い環境や musl libc では、ソースからビルドしてください。

### ソースからビルド（Rust 1.77 以降）

```bash
# Cargo で CLI を直接インストール
cargo install --git https://github.com/Aero123421/livehall livehall-cli

# またはリポジトリをクローンしてビルド
git clone https://github.com/Aero123421/livehall.git
cd livehall
cargo build --release
```

Rust ライブラリとして使う場合は `Cargo.toml` に以下を追加します：

```toml
[dependencies]
livehall = { git = "https://github.com/Aero123421/livehall", tag = "v0.6.1" }
```

### CLI の基本操作

CLI（`livehall` または `./target/release/livehall`）の使い方：

```bash
B=./target/release/livehall

# テスト曲を生成（--loud で市販の曲並みの音圧）
$B demo-signal dry.wav

# 指定した会場・席で鳴らした音を書き出す
$B render dry.wav out.wav --preset arena --seat stands

# 大型スクリーンの映画館。中央の席で、スクリーン側の3台とサブ8台を聴く
$B render dry.wav cinema.wav --preset cinema --seat middle

# 手持ちの曲を処理（--limit-top で全体ゲイン下げとリミッターの分担を指定）
$B render song.wav out.wav --preset arena --seat front --limit-top 3

# 客を入れる前の空の会場を再現（--occupancy 0.0〜1.0）
$B render dry.wav out.wav --preset warehouse --occupancy 0

# PAの低音の量を変える：クラブではサブを中高域より 7 dB 大きく調整（--sub-db 4 が v0.5.0 の量）
$B render dry.wav out.wav --preset club --sub-db 4

# ドームの最前列から最後方へ歩きながらレンダリング
$B walk dry.wav walk.wav --preset dome --from front --to back

# ISO 3382 の音響指標（T20 / T30 / EDT / C80 / D50 / Ts）を解析
$B analyze --preset hall

# 直接音のカバレッジマップを SVG で出力
$B map --preset dome --band 4000 --out map.svg

# 2×2 インパルス応答を 4ch WAV で書き出す
$B ir ir.wav --preset club

# 物理・信号処理の検証スイートとベンチマークを実行
$B validate
$B bench --preset arena
```

同梱の会場・材質・PA リグの確認や、カスタムシーン JSON の書き出し：

```bash
$B presets ; $B materials
$B rigs ; $B cabinets
$B render dry.wav out.wav --preset arena --rig arena-270
$B render mono.wav amb.wav --preset church --in mono --out ambisonics
$B scene --preset arena > my_scene.json
```

全オプション（`--pos`, `--yaw`, `--mode`, `--quality`, `--mix`, `--sub-db`, `--temp`, `--humidity`, `--processing`, `--no-towers` など）は `livehall help` で確認できます。

### WAV の入出力と IR の分割

`render` と `walk` は通常のモノ／ステレオ WAV を読みます。5.1 などの素材は先に意図した形にダウンミックスしてください。3ch を左・右・独立サブ送りとして使う場合のみ、`render --in stereo+sub` を明示します。3.0 のセンターをサブへ送る指定にもなるため、マスクが矛盾すると警告します。`walk` は移動中も `--yaw` を保ちます。切り替えが間に合わない短い音源では `--steps` を減らしてください。

```bash
$B render sends.wav mix.wav --in stereo+sub
$B render dry.wav stage.wav --out ambisonics --bits 32 --split
$B ir room.wav --preset club --split
```

AmbiX は ACN 順（W, Y, Z, X）、SN3D 正規化です。IR は入力ごとに全出力を並べます。どちらも一つの WAV に書くときはチャンネルマスクを 0 にし、順序を INFO コメントに記録します。チャンネル数だけで 3.1／5.1 と推測するソフトには `--split` を使ってください。結合ファイルの代わりに `stage-X.wav` や `room-left-to-right.wav` などのモノ WAV を出力します。

**直達音・初期反射・後期残響を別々に書き出す場合**、小会場のモード解は `--mix D,R,L` の dB 平均で低域を調整するため、3成分を独立に分離できません。足し戻す場合は比較用の IR も含め全ファイルで `--geometric-bass` を指定し、ミュート用の有限ゲインの残りも考慮してください。

```bash
$B ir direct.wav --preset club --mix 0,-60,-60 --geometric-bass
$B ir reflections.wav --preset club --mix -60,0,0 --geometric-bass
$B ir reference.wav --preset club --mix 0,0,0 --geometric-bass
```

この例では各成分が片方に等倍、もう片方に −60 dB（0.001 倍）で入ります。`direct.wav` と `reflections.wav` のサンプルごとの和を 1.001 で割ると、`reference.wav` と比較できます。

---

## デモ音声を聴く

[`demo/audio/`](demo/audio/) にヘッドホン向けのレンダリング済みサンプルを同梱しています（元音源 `00_dry.wav` は本ツールで生成したテスト曲）。`sh demo/make_demo.sh` で全 37 本のデモを再生成できます。

| ファイル | 内容 |
|---|---|
| `01_club_foh.wav` / `02_club_foh_geometric_bass.wav` | クラブ FOH：固有モード解の低域（70 Hz 以下）vs 幾何音響のみの低域 |
| `03_hall_foh.wav` / `04_arena_foh.wav` / `06_dome_foh.wav` / `09_outdoor_foh.wav` | 主要な会場の FOH 聴き比べ |
| `07_dome_rear_floor_with_delay_towers.wav` / `08_…without_delay_towers.wav` | ドーム後方平土間（`x=18 m, y=128 m`）でのディレイタワーあり／なし（レベル +2〜6 dB、C80 +0.6〜2.3 dB） |
| `10_arena_walk_front_to_back.wav` | アリーナの最前列から最後方へ歩きながらリアルタイムに IR を差し替え |
| `11_hall_foh_speakers_ortf.wav` | スピーカー再生向けの ORTF ステレオマイク受音（ホール FOH） |
| `12_club_front_head_turned_left.wav` | クラブ最前列で顔を左へ 60° 向けた状態 |
| `17_hall_back_point_source_rig.wav` / `18_hall_back_touring_rig.wav` | ホール最後列：ポイントソース PA vs ラインアレイ PA |
| `19_arena_beside_stage_own_rig.wav` / `20_arena_beside_stage_arena_270_rig.wav` | アリーナのステージ横スタンド：標準リグ vs 270°ハング付きリグ |
| `27_warehouse_foh.wav` / `32_warehouse_foh_empty.wav` | 倉庫の満員 vs 空（`--occupancy 0` で中域 T30 が 1.75 秒 → 6.06 秒に変化） |
| `15_church_foh.wav` / `35_church_foh_distributed_rig.wav` | 教会の標準 PA vs 分散コラムアレイ（`distributed`） |
| [`14_theater_foh.wav`](demo/audio/14_theater_foh.wav) / [`37_cinema_foh.wav`](demo/audio/37_cinema_foh.wav) | 舞台劇場と大型スクリーンの映画館で同じ曲を聴き比べる |

---

## ブラウザ拡張機能（Chrome / Edge）

`browser-extension/` は、そのまま読み込める拡張機能です。ブラウザのタブの音（動画、配信、音楽プレーヤー）を会場を通して鳴らします。18会場、席、18種類のスピーカー構成、ヘッドホンかスピーカーかを選べて、加わる遅延をミリ秒で確認できます。計算しているのはエンジンそのもの（WebAssembly にビルドしたもの）です。

```bash
# 拡張機能のフォルダだけを取得
git clone --depth 1 --filter=blob:none --sparse https://github.com/Aero123421/livehall.git
cd livehall
git sparse-checkout set browser-extension
```

そのあと `chrome://extensions` を開き、**デベロッパー モード**をオンにして、**パッケージ化されていない拡張機能を読み込む**から `livehall/browser-extension` を選びます。詳しい使い方と、確かめたこと・確かめていないことは [`browser-extension/README.ja.md`](browser-extension/README.ja.md) にあります。

---

## ライブラリとしての使い方

### Rust

```rust
use livehall::{create, presets, EngineConfig, Vec3};

let scene = presets::preset("arena").unwrap();
let (controller, mut processor) = create(scene, EngineConfig::new(48_000.0))?;

// 音声スレッド：任意のブロック長で動作、メモリ確保・ロック・待機なし
processor.process(&in_l, &in_r, &mut out_l, &mut out_r);

// 制御スレッド：移動・顔の向き・会場変更（裏で再計算しクリックなしで反映）
controller.set_listener(Vec3::new(3.0, 70.0, 1.6), 30.0)?;
controller.update(|s| s.mix.late_db = -3.0)?;
controller.update(|s| s.venue.occupancy = 0.0)?;
controller.set_master_gain_db(-3.0); // リアルタイム安全。次のブロックから滑らかに反映
```

多チャンネル入出力・プラグインパラメータ・状態保存の例：

```rust
use livehall::{create, EngineConfig, InputLayout, OutputLayout, ParamId, VenueLibrary};

let scene = VenueLibrary::builtin().scene("church").unwrap();
let cfg = EngineConfig::new(48_000.0)
    .with_layout(InputLayout::StereoSub, OutputLayout::Ambisonics);
let (controller, mut processor) = create(scene, cfg)?;

processor.process_multi(&[&l, &r, &sub], &mut [&mut w, &mut y, &mut z, &mut x]);

controller.set_param(ParamId::ListenerY, 0.8)?;
controller.set_param(ParamId::Bypass, 1.0)?;
let state = controller.state_json();
let (latency, tail) = (controller.latency_samples(), controller.tail_samples());
```

オフライン変換には `livehall::render_offline(&scene, fs, &l, &r, true)` が使えます。DAW プラグイン統合の詳細は [`docs/PLUGIN.md`](docs/PLUGIN.md) と `cargo run --release --example plugin_skeleton` を参照してください。

### C / C++（および Python）

`cargo build --release -p livehall-ffi` で `liblivehall_c.{so,dylib,a}` をビルドできます（ヘッダは [`crates/livehall-ffi/include/livehall.h`](crates/livehall-ffi/include/livehall.h)）：

```c
#include "livehall.h"

lh_engine *e = lh_create(48000.0, "dome", err, sizeof err);
lh_process(e, in_l, in_r, out_l, out_r, frames); /* 音声スレッド */
lh_set_seat(e, "stands");                        /* 制御スレッド */
lh_destroy(e);
```

[`examples/c/`](examples/c/)（`walk.c`, `multichannel.c`, `rigs.c`）および [`examples/python/livehall_ctypes.py`](examples/python/livehall_ctypes.py) に動作例があります。

---

## アーキテクチャ

```text
制御スレッド (Controller)          物理スレッド (worker)                    音声スレッド (Processor)
─────────────────────────         ─────────────────────────────────        ──────────────────────────────
set_scene / set_listener  ──▶  ① 機材ステージ（会場・機材変更時のみ）         process() / lh_process()
（無効なシーンは即エラー）         ・客席断面に沿ったアレイスプレー設計        ・遅延ゼロの非一様分割畳み込み
                                   ・会場内実測ベースのEQ・サブ位相/レベル     ・新IRウォームアップ後の
                                   ・ディレイタワーの遅延・レベル               クリックなしクロスフェード
                                   ・パワーバルーン、固有モードと減衰          ・ルックアヘッドリミッタ
                                ② 幾何ステージ（リスナー移動時）              ・確保・ロック・待機なし
                                   ・全ユニットの鏡像法（反射点ごとの材質）
                                   ・個体数制御つきレイトレーシング
                                   ・低域モード和の伝達関数
                                ③ 合成ステージ（顔の向き・受音方式・ミックス）
                                   ・帯域制限インパルス＋零位相フィルタバンク
                                   ・STFT拡散音場コヒーレンス後期残響
                                ──▶ ロックフリーメールボックスでIR受け渡し ──▶
```

### Workspace 構成

| Crate | 役割 |
|---|---|
| `livehall-acoustics` | 物理音響モデル、PA リグ自動設計、IR 合成（`f64`、`unsafe` 禁止） |
| `livehall-render` | 遅延ゼロ分割畳み込み（最大 4×4）、IR クロスフェード、多チャンネルリミッタ、メールボックス（`f32`） |
| `livehall` | リアルタイムエンジン本体（`Controller` + `Processor`）、パラメータ管理、JSON 状態保存 |
| `livehall-ffi` | C99 ABI（`include/livehall.h`）。C / C++ / Python などから利用可能 |
| `livehall-cli` | コマンドラインツール `livehall` |
| `livehall-wasm` | シミュレーションを WebAssembly にしたもの（JSON で要求を受ける。ブラウザ拡張機能が使う） |

---

## 同梱の18会場

FOH に無指向マイクを置き、左右無相関のステレオ信号で計算しました。`analyze --seat foh` の標準品質、客入り 0 と 1、乱数の種 1〜5 の平均です。

| 会場 | 規模・形状 | 容積 | T30 (500 Hz–1 kHz) 空 → 満員 | T30 (125 Hz, 満員) | C80 (1 kHz, 満員) |
|---|---|---:|---:|---:|---:|
| `jazz-club` | 約80席・9×15×3.2 m | 432 m³ | 0.39 → 0.36 s | 0.61 s | 19.4 dB |
| `livehouse` | 約150人・8×14×3.6 m | 403 m³ | 0.46 → 0.36 s | 0.46 s | 21.3 dB |
| `club` | 約350人・14×22×6 m | 1,848 m³ | 0.74 → 0.57 s | 0.80 s | 18.5 dB |
| `cinema` | 約500席・26×36×13 m（大型スクリーン、後方傾斜） | 11,596 m³ | 0.66 → 0.65 s | 1.01 s | 11.0 dB |
| `theater` | 約1,200席・26×36×16 m（後方傾斜） | 14,430 m³ | 1.40 → 1.31 s | 1.96 s | 7.7 dB |
| `hall` | 約2,000人・30×42×13 m | 16,380 m³ | 1.42 → 1.10 s | 1.59 s | 14.7 dB |
| `concert-hall` | 約1,700席・22×46×18 m | 18,216 m³ | 2.18 → 2.01 s | 2.27 s | 9.0 dB |
| `church` | 約400人・16×44×18 m（切妻木造屋根） | 10,560 m³ | 6.87 → 2.86 s | 3.93 s | −0.5 dB |
| `gym` | 約1,000人・30×42×12 m | 15,120 m³ | 1.77 → 1.32 s | 2.30 s | 10.8 dB |
| `warehouse` | 約2,000人・24×60×9 m | 12,960 m³ | 6.06 → 1.75 s | 2.42 s | 10.0 dB |
| `tent` | 約8,000人・50×80 m（棟高 14 m） | 42,000 m³ | 2.00 → 1.72 s | 1.76 s | 10.7 dB |
| `octagon` | 約12,000人・差し渡し 80 m（3面スタンド＋四角錐屋根） | 110,098 m³ | 2.04 → 1.41 s | 2.66 s | 11.3 dB |
| `arena` | 約15,000人・70×100×28 m（3面スタンド＋2面屋根） | 159,250 m³ | 2.34 → 1.64 s | 2.89 s | 14.6 dB |
| `expo` | 約12,000人・70×130×18 m | 163,800 m³ | 4.00 → 2.89 s | 4.40 s | 5.3 dB |
| `dome` | 約45,000人・180×180×40 m（3面スタンド＋4面屋根） | 910,800 m³ | 3.84 → 3.69 s | 4.35 s | 9.0 dB |
| `amphitheatre` | 約3,000席・ステージに木のシェル、平らな床と後方のコンクリート傾斜にベンチ | 屋外 | 0.94 → 0.88 s* | 0.88 s | 15.9 dB |
| `stadium` | 約60,000人・150×200 m（3面スタンド） | 屋外 | 2.45 → 2.57 s* | 2.22 s | 15.0 dB |
| `outdoor` | 屋根付きステージ＋芝生 | 屋外 | 0.82 → 0.82 s* | 1.10 s | 22.3 dB |

*\*屋根のない会場の T30 は拡散残響ではなく遠方からの弱い反射の減衰時間です（1 kHz EDT：野外 0.04 秒、野外音楽堂 0.07 秒、スタジアム 0.13 秒）。*

---

## 性能と検証

2 vCPU のクラウド VM 上で **48 kHz・ブロック128**（1ブロックの予算 2.667 ms）で計測：

| 会場 | IR 長 | 新しい会場（FOH校正込み） | リスナー移動 | 頭の回転 | 音声CPU（1コア比） | ブロック処理時間（中央値 / p99 / p99.9） |
|---|---:|---:|---:|---:|---:|---:|
| `club` | 1.1 s | 1.22 s | 0.16 s | 0.07 s | 1.28% | 0.022 / 0.157 / 0.240 ms |
| `hall` | 2.1 s | 0.79 s | 0.18 s | 0.08 s | 1.55% | 0.024 / 0.176 / 0.274 ms |
| `arena` | 3.6 s | 1.09 s | 0.24 s | 0.12 s | 1.74% | 0.025 / 0.170 / 0.248 ms |
| `dome` | 6.8 s | 1.44 s | 0.32 s | 0.16 s | 2.29% | 0.064 / 0.186 / 0.264 ms |
| `outdoor` | 1.6 s | 0.99 s | 0.14 s | 0.10 s | 1.57% | 0.030 / 0.188 / 0.249 ms |

数値は2回測って小さいほうです。このVMは他の処理と共有されていて、同じ測定でも回によって数十%変わります（上の会場の音声CPUは、1コアの 1.3〜2.5% の間で動きました）。物理計算はバックグラウンドスレッドで非同期に実行されるため、会場切替や移動中でも音声コールバックは途切れません。

`livehall validate` では **46項目の物理・信号処理検証**（ISO 9613-2 空気吸収、ラインアレイの −3.10 dB/距離倍 の円筒波減衰、カーディオイド／エンドファイアサブの後方キャンセル、固有モード解と鏡像和の一致、拡散音場等化、分割畳み込みと直接畳み込みの一致、ルックアヘッドリミッタ精度など）を実行でき、さらに **ワークスペース全体のテスト**（`cargo test --workspace`、音声スレッドのメモリ確保 0 回検証を含む）を備えています。

---

## 制限事項

- **会場形状は凸多面体まで**: バルコニーの下、柱の陰、曲面ドームの集音などは扱いません（どの席からもすべての音源が見通せます）。
- **指向性はパラメトリックモデル**: 特定メーカーの実測 GLL/CLF データではなくクラス代表の解析モデルです。アレイプロセッシングは回路ごとのレベル・EQ 調整で、台ごとの FIR ビーム整形は行いません。
- **DAW プラグイン本体は未同梱**: プラグインから呼び出すためのエンジン API・C ABI・雛形を提供しており、VST3/AU/CLAP バイナリ自体は含みません。実際の DAW やオーディオデバイスでは動かしていません（CI では Linux・macOS・Windows でビルドとテストを実行しています）。
- **後期残響は拡散音場扱い**: 初期反射には到来方向がありますが、後期残響は拡散音場として合成します。ステージモニター、観客の歓声、スピーカーの非線形歪みは含みません。
- **固有モード解の適用範囲**: 開口のない直方体の小会場（`club`, `livehouse`, `jazz-club` など）の低域のみ対象です。スタンド付きの会場では低域も幾何音響で計算します。
- **メモリ使用量**: リアルタイムインスタンスは 48 kHz で約 55〜240 MB（`max_ir_seconds` に依存）を使用します。`livehall render` は入力ファイル全体をメモリに読み込みます。
- **会場は類型で、実在の建物の再現ではありません**: 材質の数値は、代表的な値か、公開されている吸音率の表の値（v0.5 で加えた16種）で、どれかの建物を測ったものではありません。v0.5 では `club`・`livehouse`・`hall`・`arena` の空の状態の残響を実在の会場の調査と比べ、測定された範囲のどこに入るかを確かめました（[`docs/VENUES.md`](docs/VENUES.md)）。
- **確かめたのは測定で、聴取テストはしていません**: 検証スイートは、理論解・規格値・別解法との照合です。実際の曲での確認も、レベル・帯域バランス・低音の残り方・リミッタの働きを数値で比べたものです。聴き比べは、作者自身によるものが1回あるだけで、v0.5.1 の既定のサブのレベルはそれで決めました。v0.5.0 と v0.5.1 は公開前の独立レビューを受けていません（v0.3.0〜v0.4.2 は受けています）。

---

## ドキュメント

- [`docs/PHYSICS.md`](docs/PHYSICS.md) — 音響方程式、鏡像法・レイトレーシング・モード解・DSP の詳細
- [`docs/VENUES.md`](docs/VENUES.md) — 会場カタログ、材質データ、カスタム会場パック仕様
- [`docs/RIGS.md`](docs/RIGS.md) — PA リグプリセット、スピーカーカタログ、カスタムリグ仕様
- [`docs/PLUGIN.md`](docs/PLUGIN.md) — DAW プラグインへの組み込みガイド
- [`docs/MUSIC.md`](docs/MUSIC.md) — 音圧・リミッタ設計・市販曲での測定結果
- [`CHANGELOG.md`](CHANGELOG.md) — バージョンごとの詳細な変更履歴

---

## ライセンス

[MIT License](LICENSE)

依存 crate：`rustfft` / `realfft`（MIT/Apache-2.0）、`hound`（Apache-2.0）、`serde` / `serde_json`（MIT/Apache-2.0）。
