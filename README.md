# sakana-dedup-read

[Sakana Code](https://github.com/SakanaAI/SakanaCode) 向けの重複読み込み防止 WASM ミドルウェア（`middleware.wasm_module`）です。

> **実測の結論（先に要点）**: **通常の実作業ではほとんど発動せず（n=3 × 3 題材で発動 0 回）、実作業での費用削減効果は示せていません。** 同一範囲の `read_file` を繰り返す制御タスクでのみ短絡・削減を確認しています。実作業での常時節約を期待するプラグインではなく、安全装置・実験実装として公開しています。

セッション内で直前に読んだファイルとまったく同じ `(path, offset, limit)` に対する `read_file` を、**ディスク上で変更されていないことを WASI メタデータで検証したうえで** `tool.short_circuit` します。過去の履歴を書き換えないため、prompt cache の接頭辞を壊しません。

## 安全設計

1. **WASI メタデータ検証**: `size` と `mtime`（秒＋ナノ秒）を比較し、`bash` や外部エディタで少しでも変更されていれば通常どおり再読します。
2. **編集ツール監視**: `write_file` / `edit_file` / `apply_patch` の実行を `tool.after_execute` で検知して該当エントリを即座に無効化します。
3. **Compaction 自動検知**: `model.before_call` でメッセージ数の減少を検知すると記録を全リセットします。
4. **強制再読の逃げ道**: ショートサーキット直後にモデルが同じ `read_file` を再試行した場合は 1 回素通しするため、モデルが詰まることはありません。
5. **サイズ閾値**: 既定で 1,500 B 未満の小さいファイルは対象外です。

## 実測データ（`sakana exec --json`, `fugu-max-v2.0`）

単価は 100 万トークンあたり 入力 $1.00 / cache 読み出し $0.10 / 出力 $4.50。発動回数はセッション `.jsonl` の `role == "tool"` 本文が `[dedup-read]` で始まる件数をカウント。

### 1. 自然な実作業（n=3）— 発動せず

| 題材 | 無効（平均 ± SD） | 有効（平均 ± SD） | `read_file` 回数（有効） | `[dedup-read]` 発動回数 | 結論 |
|---|---:|---:|---|---|---|
| 複数ファイル調査→`docs_draft.md` 作成→追記→照合（n=3） | $0.13372 ± $0.01983<br>(calls: 17/12/11) | $0.12672 ± $0.04526<br>(calls: 13/19/12) | [8, 11, 3] | **[0, 0, 0]** | 発動 0 回。差はばらつき |
| 13 ファイル全文読み（cat, n=3） | $0.218 | $0.198 | — | **[0, 0, 0]** | 発動 0 回。差はばらつき |
| 5 モジュール 10 関数実装＋unittest（n=3） | $0.052 | $0.033 | — | **[0, 0, 0]** | 発動 0 回。差はばらつき |

出典: 上の表の 2 行目(13 ファイル全文読み)と 3 行目(5 モジュール 10 関数実装)は、2026-12-16 の Claude Code の別セッションが、各条件 3 回(無効・`@me/dedup-read` 単独有効)測ったものです(本リポジトリの bench には含まれません)。`[dedup-read]` の発動回数は、tool メッセージ本文を数えた値です。編集作業は、発動 0 回でも無効側のばらつきで -37% 相当に見えました。

### 2. 制御スモークテスト（同一 500 行範囲を意図的に 2 回 `read_file`, n=2）

- 無効（n=2 平均）: 最終コンテキスト 15,504 / 費用 $0.0293（2回目ウォーム時 $0.0199）
- 有効（n=2 平均）: 最終コンテキスト 10,788 (-30.4%) / 費用 $0.0169（2回目ウォーム時 $0.0175, -12.5%）
- 正解率: 両条件とも 2/2

### わかったこと

- `fugu-max-v2.0` は通常の中規模セッション（〜20 呼び出し程度）では同じ `(path, offset, limit)` を重複して `read_file` することがほぼなく、本プラグインは発動しませんでした。
- 発動し得るのは、非常に長いセッションや、同じファイルを別のサブタスクから何度も `read_file` し直すようなケースに限られます（未検証）。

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

## ソースからビルド・テスト・再現

```sh
cargo test --offline
./build.sh
sakana module check ./manifest.toml
SAKANA_SRC=/path/to/SakanaCode/core/src python3 bench/ab_dedup.py
```

## ライセンス

Apache-2.0（非公式コミュニティプラグイン）。
