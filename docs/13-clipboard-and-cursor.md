# 跨機剪貼簿與控制端游標隱藏（v0.3-clip）

> 日期：2026-10-24
> 產物：`dist-app/LAN-KVM-Setup-0.3-clip3.exe`
> SHA-256：`5D11F0CFED949EEC3FDA7DA85A4A5079FC65EC526A0437D2F2D5C1A1446274C1`

這一階段處理兩件事：

1. **任一台複製（文字／圖片／檔案），另一台能貼上**。
2. **滑鼠切到另一台後，原電腦（master）的游標要消失**，而不是沿螢幕邊緣上下移動。

---

## 1. 跨機剪貼簿

### 1.1 為什麼是 TCP 而不是 P0 UDP

P0 的 UDP 封包是無連線、未加密、且沒有重傳；剪貼簿圖片與檔案動輒數 MB，
用 UDP 分片會讓錯誤處理變得複雜。這一版用一條 TCP 連線，等 QUIC/TLS 進場再替換。

| 項目 | 值 |
|------|----|
| 埠 | TCP **45875** |
| 誰聽 | 配對角色為 `client` 的那台（B） |
| 誰連 | 配對角色為 `master` 的那台（A），每 2 秒重試 |
| 方向 | 雙向（同一條連線） |
| 編碼 | 4-byte 長度前綴 + postcard frame |

### 1.2 連線與握手

1. 雙方各送 `Hello { magic, version, id, name }`。
2. 檢查 magic／version，並確認對方 `id` 在 `config.paired` 裡；未配對直接斷線。
3. 通過後 master 先送一次目前剪貼簿（讓「先複製、後連線」也能用）。
4. 之後任一邊剪貼簿序號變更就送一個 frame。

重複連線用一個 generation 計數器處理：新連線通過握手後，舊 session 會在 120 ms 內
自行結束並 shutdown socket，不會出現兩個 writer 同時送。

### 1.3 Frame 型別

```rust
enum Frame {
    Ping,
    Text(String),
    Image { width: u32, height: u32, png: Vec<u8> },
    Files(Vec<WireFile>),   // WireFile { name, data }
}
```

- 單一 frame 上限 **192 MB**。
- 檔案：單次最多 **200 個**、總量 **128 MB**；超過的檔案會跳過並寫 log。
- 檔案會在對方寫到：
  `%LOCALAPPDATA%\LAN-KVM\clipboard\<unix-ms>\<原檔名>`
  然後以 CF_HDROP（檔案清單）放進剪貼簿，貼上時就是一般檔案。
- 檔名會過濾 `<>:"/\|?*` 與控制字元，避免路徑穿越。
- 2 天前的暫存資料夾會自動刪除。
- log 會直接寫出檔名與落地資料夾，方便判斷「貼上的到底是哪一個檔案」：

```
clipboard sent: files (1) [TEST-file-3410.txt]
clipboard received: files (1) [TEST-file-3410.txt] -> C:\Users\...\LAN-KVM\clipboard\1792805341024
```

### 1.4 檔案貼上卻貼到「上一個檔案」（`-clip3` 修正）

**症狀**：A 先複製 `test.txt` 到 B（成功），接著 B 複製 `README.txt` 到 A，A 貼上卻還是 `test.txt`。

**根因**：`clipboard-win` 的 `formats::FileList.write_clipboard()` 內部使用 `NoClear`，
只呼叫 `SetClipboardData(CF_HDROP, ...)`，**不會先 `EmptyClipboard`**。
Explorer 複製檔案時除了 CF_HDROP 還會放 `Shell IDList Array`（CFSTR_SHELLIDLIST）等格式，
而 Explorer 貼上時**優先使用 Shell IDList Array**。所以即使我們的 CF_HDROP 已指向新的
暫存檔，剪貼簿裡那份「舊的 Shell IDList」仍然指向 `D:\...\test.txt`，貼上就變成舊檔。

**修正**（`crates/lankvm-clipboard/src/lib.rs`）：

```rust
let _clipboard = Clipboard::new_attempts(10).context("open clipboard")?;
empty().context("empty clipboard")?;          // ← 先清空所有格式
formats::FileList.write_clipboard(&strings)?; // 再設定 CF_HDROP
```

**驗證**：先放入一個含 `StaleMarker` 自訂格式、`UnicodeText`、`FileDrop(stale.txt)` 的
剪貼簿，再呼叫同一條 `write_files()`：

```
before: StaleMarker, FileDrop, FileNameW, FileName, System.String, UnicodeText, Text
after : FileDrop, FileNameW, FileName        ← 只剩 CF_HDROP（FileName* 由系統衍生）
file drop: C:\...\fresh.txt
```

`lankvm-devtools clipboard-files <path>` 就是這個診斷指令。

文字與圖片沒有這個問題：arboard 的 `set_text` 走 `DoClear`，`set_image` 也會先 `empty()`。

### 1.5 回音抑制（避免兩台互丟）

寫入本機剪貼簿會讓剪貼簿序號改變，若不處理就會形成「A 收到 → 寫入 → A 又送出」的迴圈。
這一版用三層，而且**不會吞掉使用者的複製動作**：

1. **精確序號抑制**：套用對方內容時記下「自己這次寫入」的剪貼簿序號
   （`SUPPRESSED_SEQ`），writer 只忽略這一個序號。使用者在貼上後立刻複製新內容，
   序號不同，照樣送出。（舊版用 1.5 秒時間窗，會把這段時間內的複製丟掉。）
2. **套用中旗標**：寫入期間（`APPLYING`）writer 不讀取序號，避免競態回送。
3. **短窗內容比對**：同一份內容（含檔案位元組）在 3 秒內再次出現，視為
   Windows／剪貼簿檢視器／對端的回音，不再送出；超過 3 秒後重新複製同一份內容仍會同步。

實測（同機兩個 profile 互連）文字、圖片、檔案都只會各送一次、各收一次，
且「複製檔案後立刻複製文字」也能正常送出。

### 1.6 已知的行為（不是 bug）

- 檔名相同、大小相同、內容相同的檔案，在另一端貼上後看起來會**一模一樣**。
  例如兩台都有 `LAN-KVM-Setup-0.2.exe`，從 B 複製它到 A，A 貼上的當然還是同一個安裝檔。
  這點很容易和 1.4 的「貼到上一個檔案」混淆；請用**名稱不同**的檔案驗證
  （例如在 B 建 `B-測試-123.txt`），並看 log 的檔名。
- 兩台的系統時鐘如果差很多（例如差 12 分鐘），log 時間會對不起來，但功能不受影響。

### 1.7 限制

- 剪貼簿是**使用者工作階段**資源：兩台都必須登入 Windows。
  B 停在登入頁時，鍵鼠仍可用，但剪貼簿同步要等 B 登入後才會建立。
- 只有「第一個」配對角色會被使用（單一 peer）；多 peer 之後再做。
- 未加密：只在信任網段使用。

### 1.8 富格式：Excel 表格（v1.1.14）

Excel 複製範圍時會同時提供 `CF_UNICODETEXT`、`HTML Format`、`Rich Text Format` 與
`XML Spreadsheet`。1.1.14 之前只讀第一種，所以貼到另一台只剩純文字。

現在的流程：

1. `read_supported()` 先以 `RegisterClipboardFormatW` + `GetClipboardData` 讀三種具名格式
   的原始 bytes，再讀 `CF_UNICODETEXT` 當 fallback。
2. 依文件結尾修剪：HTML 用 CF_HTML 標頭的 `EndHTML`、RTF 取最後一個 `}`、XML 取最後一個
   `>`，避開 `GlobalSize` 的配置器殘留。
3. `Frame::Rich { text, formats }` 同時攜帶文字與富格式（接在既有 variant 之後，協定
   版本不變）。
4. 接收端在一次 `EmptyClipboard` 後寫入 `CF_UNICODETEXT` 與所有具名格式；記事本用文字，
   Excel／Word 用富格式。
5. 瀏覽器「複製圖片」同時有 HTML 與 bitmap、但沒有 RTF/Excel XML，此時保留圖片路徑，
   避免小畫家貼不上。

上限：每種格式 48 MB、合計 64 MB，超過就只送純文字。

### 1.9 目錄複製（v1.1.15）

Explorer 複製資料夾時，`CF_HDROP` 裡是目錄路徑。1.1.14 之前 `build_frame` 會跳過所有
非檔案項目，所以整個目錄複製不會有任何反應。

1.1.15 的流程（1.1.17 起改走串流，見 1.11；`Frame::Tree` 只保留解碼舊版）：

1. 選取中含目錄時改走 `Frame::Tree`，每個 `WireEntry { path, data }` 的 `path` 是相對於
   選取根的路徑，`data = None` 代表目錄。
2. 掃描會保留子資料夾、空目錄與相對結構；同名根目錄自動加上 ` (2)`。
3. 跳過目錄 symlink／junction 與檔案 symlink（避免遞迴）；雲端檔案仍會讀取。
   舊版上限 32 層、5,000 個項目、128 MB。
4. 接收端逐段 sanitize，拒絕 `..`、磁碟機前綴與絕對路徑，寫入
   `%LOCALAPPDATA%\LAN-KVM\clipboard\<時間>\`。
5. 以 shell data object（見 1.10）把 bundle 的根項目放進剪貼簿，Explorer 貼上時建立同樣的
   目錄樹；空目錄也會建立。

限制：不保留檔案屬性、ACL 與時間戳記。舊版超過上限會傳送部分內容；1.1.17 不再這樣做。

### 1.10 檔案／目錄剪貼簿的 shell data object（v1.1.16）

1.1.15 只寫入裸 `CF_HDROP`。Windows 11 的 Explorer 在判斷「貼上」是否可用時，會看
`Shell IDList Array` 等伴隨格式；若只複製目錄而沒有這些格式，貼上可能反灰。

1.1.16 的 `write_files`：

1. `OleInitialize`（若執行緒已有其他 apartment 則直接走 fallback）。
2. `SHParseDisplayName(parent)` 取得父資料夾 PIDL，`SHGetDesktopFolder` +
   `BindToObject` 取得 `IShellFolder`。
3. 對每個項目用 `ParseDisplayName` 取得 child PIDL。
4. `SHCreateDataObject(parent, children)` 建立 `IDataObject`。
5. `OleSetClipboard` + `OleFlushClipboard`，讓剪貼簿在 LAN-KVM 放開後仍持有完整格式：
   `DataObject`、`Shell IDList Array`、`CF_HDROP`、`FileName`／`FileNameW`、
   `Ole Private Data`。
6. 任何一步失敗就退回舊路徑：清空剪貼簿後寫 `CF_HDROP`。

限制：所有項目必須共用同一個父資料夾（LAN-KVM 的 bundle 根目錄符合此條件）；
空清單會被拒絕。接收 log 會附上實際寫入的格式清單。

### 1.11 目錄串流（v1.1.17）

1.1.16 以前整個目錄放在一個 `Frame::Tree`，受 128 MB／5,000 項目限制；超過就只送部分，
而且掃描還會把整棵樹走完並逐筆寫 log。

1.1.17 協定（tag 6-9）：

1. `TreeStart(TreeManifest)`：`Vec<TreeMeta { path, dir, size }>` 與 `total_bytes`。
   送出端只讀 metadata，不讀檔案內容。
2. `TreeChunk(Vec<u8>)`：每個檔案以 1 MiB 分塊傳送，順序與 manifest 一致。
3. `TreeEnd`：接收端比對已收位元組數與 manifest；不符就丟棄。
4. `TreeAbort(String)`：送出端取消（例如檔案被鎖住或長度改變）。

接收端流程：

1. 收到 `TreeStart` 後建立 `%LOCALAPPDATA%\LAN-KVM\clipboard\<時間>\`，先建立所有目錄與
   零位元組檔案，其餘檔案進入待寫佇列。
2. `TreeChunk` 直接寫入目前檔案；一個 chunk 可以跨檔案邊界。
3. `TreeEnd` 後驗證，再以 shell data object 發佈根項目。中途中斷或驗證失敗會刪除整個
   bundle，不會留下可貼上的半成品。

上限：16 GB、200,000 個項目、深度 32。送出端以 `path+size+mtime` 做 fingerprint，
120 秒內相同內容不重送；接收端套用後 3 秒內不回送同一棵樹。掃描最多記錄 10 個跳過項目。

大型目錄完成時系統匣會顯示通知；在通知出現前貼上仍是舊剪貼簿內容。

### 1.12 目錄傳送進度視窗（v1.1.18）

大型目錄要幾分鐘，單靠系統匣氣泡很容易漏看。1.1.18 新增 `progress.rs`：

- 邊框 `WS_POPUP`、`WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`，不搶焦點
- 用 GDI 直接畫背景、標題、說明與進度條；失敗時進度條變紅色
- 顯示在 `SPI_GETWORKAREA` 的右下角
- `TreeImport` 每 128 MB 呼叫 `progress::update`；收到 `TreeEnd` 並發佈剪貼簿後呼叫
  `progress::done`，停留 9 秒並 `Beep`
- 傳送端也顯示對應進度，完成後提示「等待接收端寫入完成」
- 視窗文字依 `config.lang` 切換中英文
- `--progress-test` 可在不傳檔案的情況下檢查視窗是否正常顯示

### 1.13 明確「以 LAN-KVM 傳送」（v1.2.0）

一般 Ctrl+C 維持 1.1.15：`Frame::Files`（128 MB／200 檔）與 `Frame::Tree`（128 MB／
5,000 項）。只有右鍵或 SendTo 的「以 LAN-KVM 傳送」會走串流：

1. Explorer／SendTo 執行 `lankvm-app.exe --send-to <paths>`。
2. 該 process POST `{"paths":[...]}` 到 `127.0.0.1:45880/api/send-tree`，然後結束。
3. 常駐 app 將 paths 放入 `EXPLICIT_SEND`；350 ms 內的多次 verb 呼叫會合併。
4. 剪貼簿 writer 迴圈取出後直接呼叫 `send_tree_stream`（不經 clipboard watcher）。
5. 接收端 `TreeImport` 寫入 bundle，`TreeEnd` 後發佈剪貼簿；兩端顯示進度視窗。
6. 650 MB 單檔、整個資料夾、多選都走同一條路徑；上限 16 GB／200,000 項。

Bundle 清理：

- `CURRENT_BUNDLE` 記錄目前剪貼簿引用的 bundle。
- 新 bundle 成功發佈後，`finalize_bundle` 刪除舊的；剪貼簿換成文字／圖片時
  `release_bundle` 刪除；程式啟動時 `cleanup_clipboard_on_start` 清空。
- 進行中的 bundle 有 `.lankvm-partial`；`cleanup_clipboard_dirs` 會保留進行中的，
  只刪超過一小時的殘留。
- 串流固定 1 MiB chunk，記憶體不隨檔案大小累積。

### 1.14 點擊與移動的順序（v1.2.3）

UDP 沒有重傳，但點擊失效不是封包遺失：主控端 `sender_loop` 把 raw motion 每 4 ms 合併
送出，Button 事件卻立刻送；最後一個 WM_INPUT 還排在主執行緒佇列時，Button 就先到了被控端，
於是點擊被注入在**上一個游標位置**。1.2.2 的按鍵遮罩又在 Motion 之前按下，讓問題更明顯。

1.2.3：

- 主控端 `flush_pending_motion`：Button／Wheel 前先送待送移動，`sleep(6 ms)` 讓主執行緒
  處理排隊中的 WM_INPUT，再送一次移動，最後才送 Button／Wheel
- 被控端 Motion 先 `submit(Motion)`，再呼叫 `ButtonSync::release_from_mask`
- 遮罩只做「放開」：`held` 的按鍵在遮罩為 0 且持續 250 ms grace 後送 Button up；
  不再由遮罩送 Button down
- 明確 Button 事件由 `ButtonSync::button` 去重；跨邊界前已按住的鍵在 Switch 後以明確
  Button down 重送

### 1.15 點擊暫留與按鍵重送（v1.2.4）

1.2.3 之後仍有偶發第一次點擊失敗。原因是主控端送出 Button 後，最後一個 raw input
WM_INPUT 可能仍在佇列，移動封包晚幾毫秒才送出；以及短暫停頓時 Button 封包可能遺失。

1.2.4：

- 被控端 `DelayedButtons`：Button 封包先放進佇列 8 ms，期間到達的 Motion 立即
  `submit`，到期才套用 Button；`Key`／`Wheel` 前先 flush 保持順序，`Switch`／`Release`
  清除
- 主控端 Button 封包連送 3 份，共用同一個 `seq`；被控端 `accept_button_seq` 以
  wrapping 比較忽略重複與過期副本
- `flush_pending_motion` 只在實際送出移動時更新 `last_motion`，按鍵後剩下的移動下個
  迴圈立刻送出
- 5 秒 `[net]` 行：主控端 `btn/pre/post`，被控端 `btnpkts/late`，可看出點擊是否有
  待送移動被 flush、或按鍵暫留期間有多少移動先到

### 1.16 序號排序點擊與逐次診斷（v1.2.5）

1.2.4 的 log 顯示無封包遺失（被控端按鍵封包數約為主控端的 3 倍），剩餘失效來自
8 ms 暫留期間把點擊後的移動也套到點擊前，以及到期時 socket 內已到達的移動尚未讀取。

1.2.5：

- 被控端 `InputQueue` 依主控端封包 `seq` 排序 Motion／Button／Key／Wheel；Button 暫留
  8 ms，較小 seq 的移動排在點擊前、較大 seq 的移動等點擊後才套用
- 到期前以零逾時 `select` 先檢查 socket，讀完已到達的封包再排序套用
- `ButtonSync::button` 按下時設定 `last_mask` bit，讓過期 grace 不會提前放開新按鍵
- 兩端逐次記錄 `[click] seq=...`（主控端 `pre/post`，被控端游標位置、等待時間、
  距上次移動時間、前景視窗代號／class），被控端另記 `[click-move]`；`[net]` 新增
  `late/hold`

### 1.17 實際注入診斷與桌面存取強化（v1.2.6）

1.2.5 的 LINE 重現 log 顯示 `[click]` 完整送達、座標在聊天列內、`late=0 hold=0`、
  `inject_fail=0`，但應用程式未切換，需在真正 `SendInput` 點加觀測並排除系統層靜默忽略。

1.2.6：

- 注入事件 `dwExtraInfo` 改為 0，不再帶自訂 `LKVM` 標記
- worker 的 `OpenInputDesktop` 先要求 `DESKTOP_JOURNALPLAYBACK`（失敗再退回原遮罩）；
  注入執行緒在所有桌面都明確 `SetThreadDesktop`
- 每次按鍵注入在 `SendInput` 前記錄 `[inject]`：實際游標位置、游標下 child/root 視窗、
  前景視窗、前景執行緒的 active／focus／capture 視窗、GUI flags、`SendInput` 結果與錯誤碼
- `[click]` 也帶相同 `click_context()` 欄位，利於分辨「未到達／去重」、「視窗或座標不符」、
  「`SendInput` 被拒」與「OS 接受但應用忽略」

### 1.18 直接 FIFO 注入與絕對座標點擊（v1.2.7）

1.2.2 用「按鍵遮罩只負責放開＋250 ms grace」修好莫名「單擊變拖拉」與遺失 up 卡住，這個
保護保留。但 1.2.3–1.2.6 為了追剩餘的偶發第一次點擊失效，層層加上主控端每次點擊
`sleep 4 ms`＋flush、被控端 8 ms 點擊暫留（連點擊後的移動一起卡住）、依序號重排、
按鍵連送 3 份與更多狀態，變成矯枉過正：點擊路徑變慢（每次點擊多 12 ms 以上），
狀態與例外變多，實際 log 卻顯示按鍵都送到、座標／前景／capture 正確、`SendInput` 成功。

1.2.7 改回成熟開源軟體 KVM（如 Deskflow、Lan Mouse）的直接模型：

- **主控端擷取順序**：低階滑鼠 hook 不再直接送 Button，而是 `PostMessage` 到 raw input
  視窗（`WM_LANKVM_BUTTON`／`WM_LANKVM_WHEEL`），與先前的 `WM_INPUT` 共用同一 FIFO
  訊息佇列；raw motion 一收到就送 `Event::Motion`。sender 只合併佇列中連續的 Motion，
  不再 sleep 或猜測等待，按鍵／滾輪一定排在前面所有移動之後。
- **絕對座標追蹤**：被控端回報虛擬桌面 bounds（`PacketKind::Screen`）；主控端以 bounded
  絕對像素追蹤被控端游標，送 `PacketKind::MotionAbs`（絕對 x,y＋該次 raw dx,dy 供邊界
  推回），不再依賴被控端的 Windows 滑鼠加速，也不會因封包延遲／遺失造成拖曳起點或
  點擊偏離。按鍵封包帶 `FLAG_BUTTON_POS` 與當下的精確 x,y；被控端注入前用絕對
  `SendInput`（必要時 `SetCursorPos` 修正 1 px 正規化誤差）校正到該位置。
- **被控端直接注入**：移除 `InputQueue`、`CLICK_SETTLE`、`socket_has_data` 與序號重排；
  MotionAbs／Button 一收到即送 injector。按鍵重複副本只由 `accept_button_seq` 去重；
  拖曳期間的按鍵遮罩內嵌在 MotionAbs flags，維持 250 ms grace 只放開、不補按。
- **相容退回**：舊被控端不送 `Screen` 時主控端維持 1.2.6 的相對移動／無座標按鍵；舊主控端
  只送相對移動時新被控端仍可運作。兩台都 1.2.7 才走絕對座標路徑。
- **診斷**：主控端 `[master] pointer mode=absolute/relative`、`[master] client screen
  bounds`、`[click] seq=... mode=abs/rel pos=(x,y)`；被控端 `[click] ... target=(x,y)|rel`、
  `[inject] ... snap=ok/fail`（有校正時）；`[net] ... abs=<次數>`。

---

## 2. 控制端游標隱藏

### 2.1 問題

舊版用 `ShowCursor(false)` 加上把游標 `ClipCursor` 在整個螢幕邊緣的長條。
`ShowCursor` 只影響呼叫執行緒的顯示計數，游標移到別的視窗時會被該視窗的
`WM_SETCURSOR` 設回來；而全高的 clip 讓真實游標仍沿邊緣上下滑動。

### 2.2 現在的做法

1. **全螢幕透明 overlay**（`windows.rs::create_cursor_hider`）：
   - `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`、`WS_POPUP`
   - `SetLayeredWindowAttributes(alpha=1)`：視覺上完全透明，但仍接收滑鼠
   - window class 的 `hCursor = NULL`，且 `WM_SETCURSOR` 直接 `SetCursor(NULL)` 回 1
   - 因為 overlay 在游標底下，`WM_SETCURSOR` 一定是由我們的視窗處理，游標就不會回來
2. **ClipCursor 改成邊緣 1×1**：即使某些情況游標仍顯示，也只會固定在一個點，
   不會沿螢幕邊緣上下跑。
3. 回切（`do_release`）或程式結束（`CursorGuard::drop`）時：
   `DestroyWindow` + `ShowCursor(true)`，游標立即恢復。
4. 建立失敗時 log 會顯示 `cursor hider failed`，仍保有 1×1 clip 的退路。

緊急取回仍是 `Ctrl+Alt+Shift+Q`（全域 LL hook，overlay 不影響）。

### 2.3 預期 log

```
[master] remote control ON (Right edge, entry ratio 32768, cursor hider on)
[master] remote control OFF (edge)
```

---

## 3. 如何驗收

兩台都安裝 `LAN-KVM-Setup-0.3-clip2.exe`，確認配對與自動連線正常，然後：

**剪貼簿**

1. A 複製一段文字 → B 貼上（記事本）。
2. B 複製一段文字 → A 貼上。
3. A 複製一張圖片（例如截圖工具）→ B 貼到小畫家。
4. **在 B 建立一個唯一檔名的檔案**（例如 `B-測試-123.txt`），複製後到 A 貼上，
   確認檔名與內容都是 B 的那一份。
5. 檔案貼上後**立刻**再複製一段文字，確認文字也會同步（舊版的 1.5 秒窗會漏掉）。
6. A 複製大檔案（> 128 MB）→ log 應出現 `clipboard files: skipping … (size limit)`，
   且不影響後續同步。

**游標**

1. A 推過邊界控制 B：A 的游標應消失，且不再沿邊緣上下移動。
2. 把 B 的游標推回進入邊界：控制權回 A，游標立即出現。
3. 在 B 上按 `Ctrl+Alt+Shift+Q`（從 A 的鍵盤）可強制取回。

**收集紀錄**後應包含兩台的 `app.log`，搜尋 `clipboard` 可看到上述事件。

---

## 4. 已知問題／下一步

- 剪貼簿連線目前與 P0 session 無關（只要配對就同步）；之後應與 QUIC 串流整合。
- 檔案是先整包讀進記憶體再送，超大檔案會吃 RAM；下一版改成分塊串流。
- 富格式剪貼簿（HTML / RTF / Excel XML）已於 v1.1.14 支援；拖放仍未做。
- 游標 overlay 會擋住 master 本機點擊（控制期間本來就該如此）；尚未做「保留本機點擊」模式。
