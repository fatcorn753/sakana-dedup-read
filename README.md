# sakana-dedup-read

[Sakana Code](https://github.com/SakanaAI/SakanaCode) 向けの重複読み込み防止 WASM ミドルウェア（`middleware.wasm_module`）です。

セッション内で直前に読んだファイルとまったく同じ `(path, offset, limit)` に対する `read_file` を、**ディスク上で変更されていないことを WASI メタデータで検証したうえで** `tool.short_circuit` し、無駄な再読によるコンテキスト肥大とトークン消費を防ぎます。過去の履歴を書き換えないため、**prompt cache の接頭辞を壊しません**。

## 安全設計

1. **WASI メタデータ検証**: `size` と `mtime`（秒＋ナノ秒）を比較し、`bash` や外部エディタで少しでも変更されていれば通常どおり再読します。
2. **編集ツール監視**: `write_file` / `edit_file` / `apply_patch` の実行を `tool.after_execute` で検知して該当エントリを即座に無効化します。
3. **Compaction 自動検知**: `model.before_call` でメッセージ数の減少を検知すると、コンテキスト圧縮が起きたと判断して記録を全リセットします。
4. **強制再読の逃げ道**: ショートサーキット直後にモデルが同じ `read_file` を再試行した場合は 1 回素通しするため、モデルが詰まることはありません。
5. **サイズ閾値**: 既定で 1,500 B 未満の小さいファイルは対象外です。

## 実測データ（制御ペア A/B 計測）

題材: 約 84 KB の Rust ファイルから同一 500 行範囲を 2 回 `read_file` で読む制御タスク（`read-only`, `fugu-max-v2.0`, 各 2 回交互実行, 他のカスタム middleware はすべて OFF）。
単価: 入力 $1.00 / cache 読み出し $0.10 / 出力 $4.50（per 1M tokens）。

| 指標 | 無効 (2回平均) | 有効 `@me/dedup-read` (2回平均) | 変化 |
|---|---:|---:|---:|
| 最終コンテキスト (`context_tokens`) | 15,504 | 10,788 | **-30.4%** |
| 未キャッシュ入力 (2回平均) | 23,645 | 11,165 | **-52.8%** |
| 未キャッシュ入力 (2回目ウォームキャッシュ時) | 15,469 | 11,203 | **-27.6%** |
| 費用 (2回平均) | $0.0293 | $0.0169 | **-42.5%** |
| 費用 (2回目ウォームキャッシュ時) | $0.0199 | $0.0175 | **-12.5%** |
| 正解率 | 2/2 | 2/2 | 変化なし |

> 注意: 意図的に同一ファイルを再読させる制御テストでの計測です。重複読み込みが起きない短いセッションでは効果はありません（オーバーヘッドもほぼゼロです）。

## インストール

```sh
git clone https://github.com/fatcorn753/sakana-dedup-read.git
cd sakana-dedup-read
./install.sh
sakana module list   # @me/dedup-read が enabled なら導入済み
```

プロジェクト単位で無効化する場合（`.sakana/config.toml`）：

```toml
[runtime.middleware_activation.modules]
"@me/dedup-read" = false
```

## ソースからビルド・テスト

```sh
cargo test --offline
./build.sh
sakana module check ./manifest.toml
```

## ライセンス

Apache-2.0（非公式コミュニティプラグイン）。
