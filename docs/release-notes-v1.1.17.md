# LAN-KVM 1.1.17

> Released 2026-12-04 · English | [繁體中文](#繁體中文)

## English

### What's new

Folders are now transferred as a **stream** instead of one in-memory frame. Multi-GB folders
work (up to 16 GB / 200,000 entries), memory stays flat, and the receiving clipboard is only
updated after the last byte arrives. The tray shows **Folder received; Paste is ready** when a
large folder is complete.

### Why 1.1.16 still looked wrong

The 1.1.16 shell-clipboard fix worked: the receiving log showed

```
clipboard received: tree (871 files, 3499 dirs, 134217726 bytes)
  -> ...\clipboard\1796347123493
  [DataObject, Shell IDList Array, CF_HDROP, FileName, FileNameW, ZoneIdentifier, Ole Private Data]
```

The test folder (`Rust重製`) was 3.37 GB / 10,305 files, while the old tree frame was capped at
128 MB / 5,000 entries. LAN-KVM sent only the first 128 MB, walked the remaining tree to log
6,020 skipped files, and took ~30 seconds per scan. The paste happened before the receiver had
finished applying the bundle, so Explorer still had the previous clipboard (the installer).

### What changed

- New streamed protocol (appended after the existing frame tags):
  - `TreeStart(TreeManifest)` — paths, directory flags and exact file sizes. No file bytes.
  - `TreeChunk(Vec<u8>)` — 1 MiB pieces of file data, in manifest order.
  - `TreeEnd` — the receiver verifies every announced byte arrived.
  - `TreeAbort(reason)` — the sender cancels cleanly; the receiver deletes the partial bundle.
- The sender scans metadata only, then streams each file in 1 MiB chunks. Flat memory use, no
  128 MB ceiling. Limits: 16 GB total, 200,000 entries, depth 32; junctions / directory symlinks
  are skipped.
- The receiver writes directly to `%LOCALAPPDATA%\LAN-KVM\clipboard\<time>\`, creates empty
  directories and zero-byte files, and publishes the shell clipboard only after `TreeEnd`.
  A partial or aborted transfer is deleted, never pasted.
- Scans stop logging after 10 skipped entries and print one summary line, so a huge `target/`
  tree no longer writes thousands of log lines or stalls for a minute.
- Identical tree sends within 120 s are ignored (Explorer can bump the clipboard sequence more
  than once per copy), and a tree just applied from the peer is not echoed back.
- The tray shows "Folder received; Paste is ready" after a transfer of 512 MB or more, and a
  warning when an oversized or failed folder is not sent.
- The receiver log now includes the elapsed apply time and the clipboard formats written.

### Compatibility

- Folder copy requires **1.1.17 on both machines** (older peers cannot decode the stream frames).
- A 1.1.17 receiver still accepts the old whole-tree frame from 1.1.15 / 1.1.16 senders.
- Text, images, files and rich formats are unchanged.

### Verified locally

- `scan_tree` keeps nested folders, empty folders, zero-byte files and duplicate root names.
- A TCP loopback test streams a nested tree with a 2.5 MB file (three chunks) and verifies the
  receiver reproduces every file, including an empty directory and a zero-byte file.
- Traversal attempts (`../evil.txt`) are rejected and the partial bundle is removed.
- `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass.

### Files

```
LAN-KVM-Setup-1.1.17.exe
size   2,910,021 bytes
SHA256 1BD98DEBB1EC554D9D4B6F1E7A7D027F27299021E1D2E40A58C4DE2DF802F305
```

### How to test

1. Install 1.1.17 on **both** machines.
2. On B, copy a large folder (use the same `Rust重製` folder if you like).
3. Wait for the tray balloon **Folder received; Paste is ready** on A. `app.log` shows
   `clipboard tree: receiving ...`, progress lines, then `clipboard received: tree ...`.
4. Paste on A: the full tree, including empty folders and files, should appear.
5. Paste a second time into another folder — it must still work.
6. Copy a folder under 128 MB to confirm the small case, and loose files to confirm the flat
   path is unchanged.

---

## 繁體中文

### 新功能

目錄改用**串流**傳送，不再把整個目錄塞進一個記憶體 frame。GB 級目錄可以傳（上限
16 GB／200,000 個項目），記憶體維持固定，而且接收端要收到最後一個位元組才更新剪貼簿。
大型目錄完成時，系統匣會顯示「資料夾已接收，可以貼上了」。

### 為什麼 1.1.16 看起來還是錯的

1.1.16 的 shell 剪貼簿其實成功了，接收端 log 已出現：

```
clipboard received: tree (871 files, 3499 dirs, 134217726 bytes)
  -> ...\clipboard\1796347123493
  [DataObject, Shell IDList Array, CF_HDROP, FileName, FileNameW, ZoneIdentifier, Ole Private Data]
```

但測試目錄（`Rust重製`）是 3.37 GB／10,305 個檔案，舊的 tree frame 上限是
128 MB／5,000 個項目。LAN-KVM 只送出前 128 MB，還把剩下的目錄樹走完、寫了 6,020 行
跳過 log，每次掃描約 30 秒。你在接收端套用完之前就按貼上，Explorer 看到的自然還是上一個
剪貼簿（安裝檔）。

### 修改內容

- 新增串流協定（接在既有 frame tag 之後）：
  - `TreeStart(TreeManifest)`：路徑、是否為目錄、每個檔案的精確大小，不含檔案內容。
  - `TreeChunk(Vec<u8>)`：每塊 1 MiB 的檔案資料，依 manifest 順序。
  - `TreeEnd`：接收端確認每個宣告的位元組都到齊。
  - `TreeAbort(reason)`：送出端取消；接收端刪除半成品。
- 送出端只掃描 metadata，再以 1 MiB 分塊讀檔傳送。記憶體固定，沒有 128 MB 上限。
  上限：總量 16 GB、200,000 個項目、深度 32；junction／目錄 symlink 會跳過。
- 接收端直接寫入 `%LOCALAPPDATA%\LAN-KVM\clipboard\<時間>\`，會建立空目錄與零位元組
  檔案，收到 `TreeEnd` 才發佈 shell 剪貼簿。中斷或取消的傳輸會刪除，不會被貼上。
- 掃描最多只記錄前 10 個跳過項目，最後補一行總結；大型 `target/` 不再產生數千行 log，
  也不會卡一分鐘。
- 120 秒內相同的 tree 只送一次（Explorer 一次複製可能讓剪貼簿序號跳好幾次）；剛從對方
  套用的 tree 也不會回送。
- 512 MB 以上的目錄完成後會顯示系統匣通知；資料夾過大或傳送失敗也會提示。
- 接收 log 會附上套用秒數與實際寫入的剪貼簿格式。

### 相容性

- 目錄複製需要**兩台都是 1.1.17**（舊版無法解碼串流 frame）。
- 1.1.17 接收端仍可接受 1.1.15／1.1.16 送出的舊整包 tree。
- 文字、圖片、檔案與富格式不變。

### 本機驗證

- `scan_tree` 保留巢狀目錄、空目錄、零位元組檔案與同名根目錄。
- TCP loopback 測試傳送含 2.5 MB 檔案（三個 chunk）的巢狀目錄，接收端完整還原，包含空目錄
  與零位元組檔案。
- 路徑逃逸（`../evil.txt`）會被拒絕，半成品目錄會刪除。
- `cargo test --workspace` 與 `cargo clippy --workspace --all-targets -- -D warnings` 通過。

### 檔案

```
LAN-KVM-Setup-1.1.17.exe
size   2,910,021 bytes
SHA256 1BD98DEBB1EC554D9D4B6F1E7A7D027F27299021E1D2E40A58C4DE2DF802F305
```

### 測試方式

1. 兩台都安裝 1.1.17。
2. 在 B 複製大型目錄（可以再用同一個 `Rust重製`）。
3. 在 A 等系統匣出現「資料夾已接收，可以貼上了」。`app.log` 會依序出現
   `clipboard tree: receiving ...`、進度、`clipboard received: tree ...`。
4. 在 A 貼上，應出現完整目錄樹、空目錄與檔案。
5. 再貼到另一個資料夾一次，必須仍正常。
6. 複製一個 128 MB 以下的目錄，確認小檔案情境；再複製多個單一檔案，確認平面路徑不變。
