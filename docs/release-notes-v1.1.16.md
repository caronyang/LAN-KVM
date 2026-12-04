# LAN-KVM 1.1.16

> Released 2026-12-04 · English | [繁體中文](#繁體中文)

## English

### What's new

Fixes folder paste: after 1.1.15 received a folder, Explorer on the receiving machine could
still show **Paste** greyed out. The clipboard now gets the same shell data object that Explorer
itself publishes, so a received folder can be pasted straight away.

### Why Paste stayed greyed out

1.1.15 received the tree correctly — the log showed
`clipboard received: tree (...) -> C:\Users\...\LAN-KVM\clipboard\<time>` — and wrote a bare
`CF_HDROP` drop list. On Windows 11, a drop list that contains only a directory is not always
enough: Explorer inspects the accompanying shell formats when it decides whether **Paste** is
enabled, and a bare `CF_HDROP` can leave the menu item disabled even though the path exists.

### What changed

- Received files and folders are now published through the shell data object path
  (`SHCreateDataObject` + `OleSetClipboard` + `OleFlushClipboard`), the same formats Explorer
  produces for its own copy: `CF_HDROP`, `Shell IDList Array`, `FileName`/`FileNameW`,
  `DataObject` and `Ole Private Data`.
- The data object is flushed, so the clipboard keeps working after LAN-KVM releases it.
- If the calling thread has no usable OLE apartment, the code falls back to the previous
  cleared `CF_HDROP` path instead of failing.
- An empty file list is rejected instead of leaving an empty clipboard.
- The receive log now appends the clipboard format names it wrote, e.g.
  `clipboard received: tree (12 files, 4 dirs, ...) [DataObject, Shell IDList Array, CF_HDROP, ...]`,
  so a future report shows immediately whether the shell formats are present.

### Verified locally

- `clipboard-files` on a folder now leaves `DataObject`, `Shell IDList Array`, `CF_HDROP`,
  `FileName`, `FileNameW` and `Ole Private Data` on the clipboard.
- Invoking Explorer's own Paste verb created the full tree, including the empty subfolder.
- Loose-file copy/paste still works.
- `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass.

### Files

```
LAN-KVM-Setup-1.1.16.exe
size   2,899,142 bytes
SHA256 E5EAE954A2BED7197038FCB6A46A3265A8B20EA96EC99D39CC0D863A32836351
```

### How to test

1. Install 1.1.16 on **both** machines (the receiver needs 1.1.16 for the shell clipboard; the
   sender can stay on 1.1.15).
2. On machine B, copy a folder that contains a subfolder, an empty folder and a few files.
3. On machine A, right-click a folder in Explorer. **Paste** should now be enabled.
4. Paste: the same tree, empty folder and file contents should appear.
5. Paste a second time into another folder — it must still work (the clipboard is flushed).
6. Copy loose files (no folder) and paste — the flat file path must still work.
7. If Paste is still greyed out, open `app.log` and find the `clipboard received: tree ... [...]`
   line; the bracketed format list shows what was actually written.

---

## 繁體中文

### 新功能

修正目錄貼上：1.1.15 已經能收到目錄，但接收端的 Explorer 仍可能讓**貼上**反灰。現在改用
Explorer 自己複製時所用的 shell data object，收到的目錄可以直接貼上。

### 為什麼貼上還是反灰

1.1.15 確實有收到目錄樹——log 會出現
`clipboard received: tree (...) -> C:\Users\...\LAN-KVM\clipboard\<時間>`——但只寫入裸的
`CF_HDROP`。在 Windows 11，只包含目錄的 drop list 不一定足夠：Explorer 在判斷**貼上**
是否可用時，會看一起提供的 shell 格式；只有 `CF_HDROP` 時，即使路徑存在，選單項目仍可能
保持停用。

### 修改內容

- 收到的檔案／目錄改走 shell data object（`SHCreateDataObject` + `OleSetClipboard` +
  `OleFlushClipboard`），格式與 Explorer 自己複製時相同：`CF_HDROP`、`Shell IDList Array`、
  `FileName`／`FileNameW`、`DataObject` 與 `Ole Private Data`。
- 寫入後會 flush，LAN-KVM 放開剪貼簿後仍可正常貼上。
- 若目前執行緒沒有可用的 OLE apartment，會退回原本「清空後寫 `CF_HDROP`」的路徑，不會失敗。
- 空檔案清單會直接拒絕，不會留下空剪貼簿。
- 接收 log 會附上實際寫入的剪貼簿格式，例如
  `clipboard received: tree (12 files, 4 dirs, ...) [DataObject, Shell IDList Array, CF_HDROP, ...]`，
  下次回報時可立刻看出 shell 格式是否存在。

### 本機驗證

- 對資料夾執行 `clipboard-files` 後，剪貼簿上有 `DataObject`、`Shell IDList Array`、
  `CF_HDROP`、`FileName`、`FileNameW` 與 `Ole Private Data`。
- 透過 Explorer 自己的「貼上」verb 可建立完整目錄樹，包含空子目錄。
- 單一檔案複製／貼上仍正常。
- `cargo test --workspace` 與 `cargo clippy --workspace --all-targets -- -D warnings` 通過。

### 檔案

```
LAN-KVM-Setup-1.1.16.exe
size   2,899,142 bytes
SHA256 E5EAE954A2BED7197038FCB6A46A3265A8B20EA96EC99D39CC0D863A32836351
```

### 測試方式

1. 兩台都安裝 1.1.16（接收端需要 1.1.16 才有 shell 剪貼簿；送出端可維持 1.1.15）。
2. 在 B 機複製一個含子資料夾、空目錄與數個檔案的資料夾。
3. 到 A 機在 Explorer 對資料夾按右鍵，**貼上**應該已可用。
4. 貼上後應出現同樣的目錄樹、空目錄與相同內容。
5. 再貼到另一個資料夾一次，必須仍可貼上（剪貼簿已 flush）。
6. 複製多個單一檔案（不含資料夾）貼上，原本的平面檔案路徑必須仍正常。
7. 若「貼上」仍反灰，請打開 `app.log` 找 `clipboard received: tree ... [...]`，中括號內的
   格式清單就是實際寫入的內容。
