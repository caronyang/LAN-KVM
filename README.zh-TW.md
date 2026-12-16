# LAN-KVM

![Platform](https://img.shields.io/badge/platform-Windows-0078D4?style=flat-square)
![Version](https://img.shields.io/badge/version-1.2.7-2ea44f?style=flat-square)
![UI](https://img.shields.io/badge/UI-English%20%2F%20%E7%B9%81%E9%AB%94%E4%B8%AD%E6%96%87-E67E22?style=flat-square)
![License](https://img.shields.io/badge/license-GPL--3.0-blue?style=flat-square)

[English](README.md) | **繁體中文**

Windows 軟體式 KVM：在同一個區域網路的 2–3 台電腦之間共用一組鍵盤／滑鼠。
把游標推過螢幕邊界，另一台就接手——包含 **Windows 登入畫面與 UAC**。
雙向剪貼簿（文字／圖片／檔案）與跨機檔案傳輸，控制期間原電腦的游標會消失。

> **狀態：v1.2.7（更簡單的直接注入路徑＋絕對座標追蹤）。** 已在兩台 Windows 11 實機
> （有線區域網路）驗收：邊界切換、登入畫面操作、Num Lock、開機自動啟動、雙向剪貼簿
> （文字／表格／截圖／檔案／目錄）。
>
> v1.2.7 移除了 1.2.2 之後層層加上去的矯枉過正計時機制。1.2.2 用「遮罩只負責放開＋250 ms
> grace」修正了莫名「單擊變拖拉」，這個保護保留。後續版本又加了主控端每次點擊 sleep 4 ms、
> 被控端 8 ms 點擊暫留（連點擊後的移動也一起卡住）、依封包序號重排、連送 3 份與更多診斷，
> 讓點擊路徑變慢、狀態變多。v1.2.7 改採成熟開源軟體 KVM 的直接模型：主控端把滑鼠按鍵
> 投遞到與 raw motion 相同的 FIFO 訊息佇列、事件照原順序立即送出，不再有額外 sleep；主控端
> 以絕對像素追蹤被控端游標，移動封包直接攜帶絕對座標（不受 Windows 滑鼠加速影響），按鍵
> 封包也帶精確目標位置，被控端在注入前先校正到該位置，因此移動封包延遲或遺失都不會讓點擊
> 偏掉。被控端仍只在遮罩維持「放開」250 ms 後才放開卡住的按鍵，控制結束、桌面切換與退出
> 時一定會放開所有按鍵。兩台都安裝 1.2.7 才走絕對座標路徑；新舊混用會自動退回相對移動，
> 仍可運作。
> v1.2.6 加入實際注入點診斷；v1.2.5 依序號排序被控端輸入；v1.2.4 短暫暫留按鍵並連送按鍵
> 封包；v1.2.3 在按鍵前先送出待送移動；v1.2.2 修正單擊變拖拉與 UDP 遺失後按鍵卡住：移動與
> ping 封包帶主控端按鍵遮罩，被控端只在遮罩持續「放開」250 ms 後才釋放，正常拖拉不會被
> 瞬間打斷；控制結束、桌面切換與程式退出時也會釋放殘留按鍵。
> v1.2.1 修正 1.2.0 的 regression：一般 Ctrl+C 複製目錄完全沒反應，因為舊的整包 tree
> 建置器在改寫時被移除了。現在一般目錄複製恢復 1.1.15 行為（128 MB／5,000 個項目）。
> v1.2.0 讓一般 Ctrl+C／Ctrl+V 完全維持 1.1.15 行為（128 MB／200 個檔案、目錄 5,000 個
> 項目），另外在右鍵選單與「傳送到」加入 **以 LAN-KVM 傳送**。只有選這個動作時才用 1.1.17
> 的分塊串流：上限 16 GB、650 MB 單檔也可以，兩端顯示置頂進度視窗，接收端完成後把 bundle
> 放進剪貼簿再貼上。剪貼簿只保留目前這一份 bundle；剪貼簿換內容或程式啟動時會刪除舊的，
> 不會隨每次複製累積硬碟或記憶體。
> v1.1.16 改用和 Explorer 相同的方式把收到的檔案／目錄放進剪貼簿：shell data object，
> 同時帶 `CF_HDROP`、`Shell IDList Array` 與 `FileNameW`，避免「貼上」反灰。
> v1.1.15 支援複製整個目錄：子資料夾（包含空目錄）與相對路徑都會保留。
> v1.1.14 會在純文字之外一併傳送富格式（HTML、RTF、Excel XML），所以在 Excel 框選的表格，
> 貼到另一台仍是有框線、填色、數字格式與合併儲存格的表格。v1.1.13 修正「在被控端操作
> 一段時間後，推邊界回不去、要試很多次」；v1.1.12 改成先移動再顯示游標並確認回程高度；
> v1.1.10 讓游標回到離開高度、修正顯示模式改變後邊界失效；v1.1.9 修正開機時 service 的
> `Instant` underflow panic。

---

## 功能

- **無縫邊界切換**：游標推過設定的邊界即切換；推回進入邊界即取回。
  切入推力、時間窗、回切越界都可調整。
- **登入畫面／UAC 可操作**：client 端由 LocalSystem 服務 + `winsta0\Winlogon`
  helper process 注入，即使對方還沒登入，也能點密碼欄位、輸入密碼。
- **雙向剪貼簿**：任一台複製文字／圖片／檔案／整個目錄，另一台直接貼上；在 Excel 框選的
  範圍或 Word 內容會一併帶過去表格格式與樣式，複製目錄會保留子資料夾與相對路徑，
  記事本等純文字目標仍收到純文字
  （TCP 45875、回音抑制；檔案會放在 `%LOCALAPPDATA%\LAN-KVM\clipboard\`）。
- **自動探索與配對**：區網探索、3 位數配對碼、持久化 ID；
  開機順序、DHCP 換 IP 都會自動處理。
- **開機自動啟動**：服務開機啟動、托盤程式登入後啟動、自動重連。
- **中英文介面**：預設 English，可在 UI 切換繁體中文；系統匣選單跟著同一個設定。
- **一鍵收集紀錄**：把兩台的 log 收進同一個資料夾
  （每檔最多 2 MB、串流傳輸）；UI 顯示目前大小，並可「清除紀錄」。
- 沒有黑窗、不需要驅動、不需要額外硬體。

## 需求

| | |
|---|---|
| 作業系統 | Windows 10 / 11 x64 |
| 網路 | 兩台在同一個區域網路／網段 |
| 安裝 | 需要管理員權限（服務＋防火牆規則） |
| 剪貼簿 | 兩台都要登入 Windows（剪貼簿是使用者工作階段資源） |

## 安裝

從 **[Releases](https://github.com/caronyang/LAN-KVM/releases/latest)** 下載最新安裝檔：

```
LAN-KVM-Setup-1.2.7.exe
```

**請以系統管理員權限執行安裝檔**（右鍵 →「以系統管理員身分執行」，或 UAC 按「是」）。
沒有提權會無法安裝 `Program Files` 下的檔案、SYSTEM 服務與 Explorer 右鍵選單。
選 English 或 繁體中文，然後：

1. 在 **A** 開啟 LAN-KVM（系統匣圖示 → 開啟設定）。
2. 重新掃描 → 選 **B** → 配對。
3. **B** 會顯示 3 位數配對碼，在 **A** 輸入。
4. 完成。把游標推過 UI 設定的邊界即可控制。

安裝程式會建立服務、防火牆規則、開機排程、捷徑與登入自動啟動。
解除安裝請用 Windows「設定 → 應用程式」。

IT 大量部署可用無聲安裝（請在**已提權**的 PowerShell／命令提示字元執行）：

```powershell
LAN-KVM-Setup-1.2.7.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART
```

## 卡住時（緊急取回）

| 熱鍵 | 作用 |
|---|---|
| `Ctrl+Alt+Shift+Q` | 正常釋放（engine 還有回應時） |
| `Ctrl+Alt+Shift+R` | **強制取回**：即使 engine 卡死也會結束它、清掉游標裁切/overlay，並在 60 秒內不自動重連 |

同樣的功能也在：系統匣右鍵「強制取回滑鼠」、UI 右上角紅色按鈕、`POST /api/emergency`。
熱鍵是全域的，游標被隱藏、螢幕被透明 overlay 蓋住時仍然有效。

## 運作方式

| Port | Protocol | 用途 |
|------|----------|------|
| 45870 | UDP | 探索／配對 |
| 45871 | UDP | 控制（切換、釋放、keepalive） |
| 45872 | UDP | 輸入事件（滑鼠／鍵盤） |
| 45873 | TCP | 紀錄收集 |
| 45875 | TCP | 剪貼簿同步 |
| 45880 | TCP（loopback） | 瀏覽器 UI／本機 API |

- **Master** = 有實體鍵鼠的那台；**client** = 被控制的那台。
- client 的注入由 SYSTEM 服務執行，所以鎖定畫面也能用。
- 剪貼簿用簡單的長度前綴 + postcard 協定；client 監聽、master 主動連線。

## 從原始碼建置

需求：Rust 1.80+、Visual Studio Build Tools（MSVC）、Inno Setup 6.7+（只在打包安裝檔時需要）。

```powershell
cargo build --release -p lankvm-app -p lankvm-service
installer\build.cmd        # -> dist-app\LAN-KVM-Setup-1.2.7.exe
```

本機檢查：

```powershell
cargo test --workspace
cargo build -p lankvm-devtools
.\dist\run-local-tests.ps1
```

## 文件

- [架構決策與修訂 v0.2](docs/02-decisions-and-architecture.md)
- [P0 PoC 使用說明](docs/03-p0-usage.md)
- [P0 兩台實機測試結果](docs/05-p0-results.md)
- [服務 + 登入畫面 PoC](docs/06-service-login-poc.md)
- [v0.2 安裝版 App（探索／配對）](docs/11-app-installer.md)
- [兩台實機驗收總結](docs/12-stage-summary.md)
- [跨機剪貼簿與游標隱藏（v0.3）](docs/13-clipboard-and-cursor.md)
- [中英文介面與 Inno Setup 安裝程式（v0.4）](docs/14-bilingual-and-inno.md)
- [延遲與「跳回」修正（v1.1.1–1.1.7）](docs/15-latency-and-reconnect.md)
- [Release notes v1.1.7](docs/release-notes-v1.1.7.md)
- [Release notes v1.1.8](docs/release-notes-v1.1.8.md)
- [Release notes v1.1.9](docs/release-notes-v1.1.9.md)
- [Release notes v1.1.10](docs/release-notes-v1.1.10.md)
- [Release notes v1.1.11](docs/release-notes-v1.1.11.md)
- [Release notes v1.1.13](docs/release-notes-v1.1.13.md)
- [Release notes v1.1.14](docs/release-notes-v1.1.14.md)
- [Release notes v1.1.15](docs/release-notes-v1.1.15.md)
- [Release notes v1.1.16](docs/release-notes-v1.1.16.md)
- [Release notes v1.1.17](docs/release-notes-v1.1.17.md)
- [Release notes v1.1.18](docs/release-notes-v1.1.18.md)
- [Release notes v1.2.0](docs/release-notes-v1.2.0.md)
- [Release notes v1.2.1](docs/release-notes-v1.2.1.md)
- [Release notes v1.2.2](docs/release-notes-v1.2.2.md)
- [Release notes v1.2.3](docs/release-notes-v1.2.3.md)
- [Release notes v1.2.4](docs/release-notes-v1.2.4.md)
- [Release notes v1.2.5](docs/release-notes-v1.2.5.md)
- [Release notes v1.2.6](docs/release-notes-v1.2.6.md)
- [Release notes v1.2.7](docs/release-notes-v1.2.7.md)
- [紀錄輪替與打包](docs/16-log-retention.md)
- [防毒／EDR 與程式簽章策略](docs/04-av-and-signing.md)

## 已知限制

- **未簽章**：SmartScreen／McAfee／Apex One 可能提示或隔離；必要時請加 hash 白名單，
  正式簽章已在規劃中。
- **P0 傳輸未加密**：純 UDP/TCP，配對碼只有 3 位數，只可在信任網段使用；
  下一版會換成 QUIC/TLS + SPAKE2。
- **僅支援 Windows**：macOS／Linux 尚未實作。
- **剪貼簿需要兩台都登入**：登入畫面只支援鍵鼠。
- **富格式剪貼簿需要兩台都是 v1.1.14 以上**：舊版仍可同步文字／圖片／檔案，但無法套用
  Excel／Word 的富格式 frame。
- **一般目錄複製仍維持 1.1.15 限制**：128 MB／200 個平面檔案，目錄 128 MB／5,000 個項目。
  只有「以 LAN-KVM 傳送」才走串流。
- **「以 LAN-KVM 傳送」需要兩台都是 v1.2.0**：1.1.x 接收端無法解碼串流 frame。一般文字／
  圖片／檔案／目錄同步仍可與 1.1.15 相通。串流上限 16 GB／200,000 個項目，會跳過目錄
  junction／symlink，且不保留檔案屬性、ACL 與時間戳記。
- **大型傳送要等進度視窗顯示「資料夾已接收」再貼上**：資料會先寫到
  `%LOCALAPPDATA%\LAN-KVM\clipboard\`，完成前貼上仍是上一個剪貼簿內容。進度視窗每 128 MB
  更新一次，完成後會停留 9 秒。接收端需要足夠的磁碟空間。
- **剪貼簿 bundle 不會一直累積**：只保留目前剪貼簿引用的那一份；剪貼簿換成文字、另一組
  檔案或下一次傳送時會刪除舊的，程式啟動時也會清除上次留下的暫存。
- **目錄貼上需要接收端是 v1.1.16 以上**：v1.1.15 只寫入裸 `CF_HDROP`，
  Windows 11 可能讓「貼上」反灰。
- **多螢幕／混合 DPI** 尚未實機驗收。
- Windows 11 的托盤圖示可能收在 `^` 裡，第一次請拖到工作列固定。

## 授權

[GPL-3.0-or-later](LICENSE)。本專案為 clean-room 實作，沒有複製 Deskflow／GPL-2.0-only
程式碼；若日後引用，授權需重新檢討。
