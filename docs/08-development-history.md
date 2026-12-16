# LAN-KVM 研發歷程與接手說明

> 日期：2026-10-22  
> 版本：v0.1-local  
> Repository：<https://github.com/caronyang/LAN-KVM>（Private）  
> 初始快照：`2d4b6c5 Initial commit: LAN-KVM v0.1-local`

這份文件記錄專案從需求、技術選型、PoC、失敗與修正，到目前可交接的狀態。目標是讓另一台電腦／另一位開發者不用重讀整段對話，也能在 30 分鐘內接手。

---

## 1. 專案目標

做一套常駐式軟體 KVM：

- Windows / macOS / Linux 架構，但目前只有 Windows 可實測
- 同網段自動探索、配對
- 任一電腦可設為主控端，2–3 台共用鍵鼠
- 左／中／右版面，滑鼠跨螢幕邊界切換
- 游標要「絲滑」：主控端游標隱藏、遠端從對應邊界進入
- 英文（預設）／中文
- 剪貼簿共享（文字／圖片）
- 檔案傳輸（拖放＋複製貼上）
- **可操作 Windows 登入畫面 / UAC**（這是架構最大的約束）
- 開源、GPL-3.0-or-later
- 品牌 LAN-KVM，Logo 定案 Seam（兩個螢幕 + 各跨內側一半的左右雙向箭頭）

---

## 2. 技術選型結論

| 項目 | 決策 | 理由 |
|------|------|------|
| 語言/框架 | **Rust + Tauri 2**（UI 尚未做） | Win32 控制完整、常駐資源小、QUIC/TLS 生態成熟、跨平台 |
| 替代方案 | C#/.NET 10 + WinUI 3 | 若確定 Windows-only 且團隊熟 C#，仍可考慮 |
| 不採用 | fork Deskflow | GPL-2.0-only、C++/Qt、舊協定；但可作為行為參考 |
| 協定 | P0 用 28-byte UDP；正式版 QUIC + TLS | P0 先驗證延遲/邊界，正式版才做加密/配對 |
| 探索/配對 | 規劃 mDNS-SD + UDP broadcast + SPAKE2/SAS | 尚未實作 |
| 授權 | GPL-3.0-or-later | 開源；clean-room，沒有直接複製 Deskflow 程式碼 |
| 登入畫面 | Windows Service（LocalSystem）+ SYSTEM session agent + 桌面切換 | 一般使用者程式無法碰 Winlogon secure desktop |
| 驅動 | 不採用 | 簽章/WHQL/BSOD 成本太高；v1 用服務 + hook/SendInput |

詳細評估見 `docs/01-tech-selection.md`、`docs/02-decisions-and-architecture.md`。

---

## 3. 研發時間線（高階）

| 階段 | 內容 | 結果 |
|------|------|------|
| 需求與評估 | 需求拆解、技術棧、登入畫面可行性、風險 | 選定 Rust/Tauri + 服務架構 |
| 品牌 | 5 個極簡 Logo 草案 | 選定 Seam；輸出 SVG/PNG/ICO/ICNS/托盤圖示 |
| P0 骨架 | Rust workspace、core/input/net/platform/agent | `cargo test` 通過 |
| Windows 診斷 | `probe`（session/desktop/DPI/monitor/cursor） | 兩台實機可跑 |
| 輸入 PoC | low-level hook、Raw Input、SendInput、邊界切換 | 兩台實機成功由 A 控制 B |
| 登入畫面 PoC | Windows Service、winlogon token、SYSTEM session agent、桌面 watcher | Default ↔ Winlogon 切換成功 |
| Winlogon hook | 每桌面 worker + hook 計數 | Winlogon 收得到鍵鼠 |
| Winlogon 注入 | 本機封包 → injector thread → SendInput | 登入畫面游標可移動、Caps Lock 可切換 |
| 單機引擎 | 剪貼簿文字/圖片/檔案、監聽、postcard wire format、檔案分塊複製 | 全部 PASS |
| v0.1-local | 測試包、腳本、文件、GitHub private repo | 已提交 |

---

## 4. 目前架構

```
┌──────────────────────────────────────────────┐
│ lankvm-agent.exe（產品骨架）                 │
│  probe / version；不含 hook/keylog/UDP       │
└──────────────────────────────────────────────┘

┌──────────────────────────────────────────────┐
│ lankvm-service.exe（LocalSystem Service）    │
│  - supervisor：監控 active console session   │
│  - 以 winlogon.exe token 啟動 session agent  │
└───────────────────┬──────────────────────────┘
                    │ CreateProcessAsUserW (SYSTEM)
┌───────────────────▼──────────────────────────┐
│ session agent（session 1, SYSTEM）           │
│  - 每 250ms 觀察 OpenInputDesktop            │
│  - Default/Winlogon 切換時重建 worker        │
│  - worker：SetThreadDesktop + hooks           │
│  - injector：另一個 thread，SendInput         │
│  - P0 UDP client（config client_port）        │
└──────────────────────────────────────────────┘
```

### 重要設計決策

1. **hook worker 與 injector 分開**
   - 實測：在掛 low-level hook 的執行緒直接 `SendInput` 會失敗（`inject_fail=1`）。
   - 修正：client 模式**不掛 hook**，另開 injector thread 執行 `SendInput`。
   - injector **不要** `SetThreadDesktop`；實測那樣反而讓 `SendInput` 失敗。`SendInput` 會打到目前 active input desktop；Default/Winlogon 都是。

2. **master 的 liveness guard**
   - 舊版：主控端一到邊界就隱藏游標，若 client 離線會卡住。
   - 現在：必須在 3 秒內收到 PONG 才允許切換；否則印 `client not reachable` 並留在本地。

3. **release 原因修正**
   - 舊版所有 `WM_LANKVM_RELEASE` 都標成 `peer`，包括 timeout。
   - 現在用 `RELEASE_REASON` 區分 `hotkey/peer/timeout/edge/stop`。

4. **角色是手動的**
   - P0 用 `--role master/client`；沒有自動偵測「哪台有實體滑鼠」。
   - 使用 B 的滑鼠要讓 B 當 master；B 當 client 時，B 的滑鼠只會動 B 自己。
   - 本地取回 / 雙向控制 / 動態 master 尚未實作。
5. **P0 回切方向**
   - client 不掛本地 hook；回切是 client 依 master 送來的 `dx` 累積，游標回到進入邊界再外向 2px 即送 Release（2026-10-23 修正，原本要 30px）。
   - 操作上是**移動 master 的實體滑鼠**把游標推回 client 的進入邊界；client 本地鍵鼠刻意不參與。
   - 亦可按 `Ctrl+Alt+Shift+Q`。
   - 版面左右由 master 的 `--edge right|left` 設定；v1 UI 用佈局畫布設定。

---

## 5. 目前可用的功能

### 5.1 單機已驗證

| 功能 | 指令 | 狀態 |
|------|------|------|
| 系統資訊 | `lankvm-agent.exe probe` | PASS |
| 相對注入 | `lankvm-devtools.exe inject-test` | PASS |
| 絕對注入 | `lankvm-devtools.exe abs-test` | PASS（滑鼠靜止時） |
| 剪貼簿文字/圖片/檔案 | `lankvm-devtools.exe clipboard-test [--files ...]` | PASS |
| 剪貼簿監聽 | `lankvm-devtools.exe clipboard-watch` | PASS |
| 本機檔案複製 | `lankvm-devtools.exe file-test --source ... --dest ...` | PASS |
| 本機 P0 注入 | `lankvm-devtools.exe local-winlogon-test` | PASS（滑鼠/Caps Lock） |
| Service 安裝/移除 | `lankvm-service.exe install/uninstall` | PASS |
| Default/Winlogon | `session.log` | PASS |
| Winlogon hook | `session.log` `Winlogon: hooks active` | PASS |
| Winlogon SendInput | 本機封包 | PASS |

### 5.2 跨機已完成但被網路阻擋

A（master）→ B（service client）的 P0 UDP：

- 程式路徑已完成
- B 本機 loopback 可收
- A ping B 正常
- **A→B UDP 封包沒到 B**：最可能是 Apex One/EDR 或 VM 網路政策
- Windows 防火牆不是原因：A 的三個 profile 都是關閉；B 用 `netsh` 可看到 UDP 45871 allow 規則

這個問題必須在乾淨 VM（無 Apex One）或由 IT 放行後才能完成跨機登入畫面測試。

> **2026-10-23 更新**：已在另一個場域（`192.168.68.0/22`，Win11 + McAfee）完成驗證：UDP 10/10、RTT 6–10 ms、跨機滑鼠/鍵盤、Winlogon 注入 `inject_fail=0`。原 blocker 確認為上一個場域的 EDR/網路政策，非程式問題。詳見 `docs/10-test-log-20261023.md`。

---

## 6. 測試環境與帳密/位置（交接用）

| 角色 | 主機/路徑 | IP | 備註 |
|------|-----------|----|------|
| A | `D:\caron\99_temp\LAN-KVM` | `192.168.137.1` | Windows 防火牆關閉；曾用 debug devtools |
| B | `D:\99_Temp\opencode\LAN-KVM` | `192.168.137.53` | Apex One；Wi-Fi；service 在此 |
| 網路 | 192.168.137.0/24 | — | A 是 gateway `.1`；B ping 得到 A |
| 實體 KVM | 一組 USB 鍵鼠 | — | 切到 A 時 A 是 master；切到 B 時 B 可當 master |

> 不要假設 A/B 名稱；以 IP 與 `Get-NetUDPEndpoint` 判斷哪台在監聽。

---

## 7. 建置與執行

### 7.1 從另一台電腦接手

```powershell
git clone https://github.com/caronyang/LAN-KVM.git
cd LAN-KVM
cargo build -p lankvm-devtools -p lankvm-service -p lankvm-agent
cargo test --workspace
```

需求：

- Rust stable（目前本機 1.86 / MSVC；image 已 pin 0.25.9 以符合 MSRV）
- Windows 10/11
- Node/npm 尚未需要（Tauri UI 未做）

### 7.2 Apex One / 防毒

- release/dev-fast 的 service/devtools 可能被 Apex One 立即刪除
- 目前可用的是 **debug**：
  - `target\debug\lankvm-service.exe`
  - `target\debug\lankvm-devtools.exe`
- 正式版必須簽章 + 白名單；見 `docs/04-av-and-signing.md`
- 不要在正式機器關閉防毒

### 7.3 Service

```powershell
# 管理員 PowerShell
.\target\debug\lankvm-service.exe install
New-Item -ItemType Directory -Force C:\ProgramData\LAN-KVM | Out-Null
Set-Content C:\ProgramData\LAN-KVM\config.txt "client_port=45871"
.\target\debug\lankvm-service.exe stop
.\target\debug\lankvm-service.exe start
```

Logs：

```
C:\ProgramData\LAN-KVM\logs\service.log
C:\ProgramData\LAN-KVM\logs\session.log
```

---

## 8. P0 封包格式（給後續接手）

`crates/lankvm-net/src/lib.rs`

```
28 bytes:
magic "LKVM" [0..4]
version u8 [4]
kind u8 [5]
flags u16 [6..8]
seq u32 [8..12]
a i32 [12..16]
b i32 [16..20]
c i32 [20..24]
d i32 [24..28]
```

種類：

```
1 Hello
2 Switch   a=Y ratio(0..65535), b=entry edge(1=left,2=right)
3 Motion   a=dx, b=dy
4 Button   a=button(1..5), b=down
5 Key      a=scan, b=down, c=extended
6 Wheel    a=delta, b=horizontal
7 Release  a=reason
8 Ping     a=ms
9 Pong     a=ms
```

P0 **沒有加密、沒有配對、沒有 ACK**；正式版要換 QUIC/TLS。

---

## 9. 失敗與修正紀錄（重要）

| 問題 | 原因 | 修正 |
|------|------|------|
| A→B 一直 `client not reachable` | service 沒收到 UDP；B 防火牆規則一開始不存在 | 加規則後仍有問題；`netsh` 證實規則存在，最後判定是 Apex One/EDR/VM 網路 |
| `Get-NetFirewallRule` 查不到規則 | 原則存放區/顯示差異 | 用 `netsh advfirewall firewall show rule name=...` 驗證 |
| 主控端 `OFF (peer)` 但其實是 timeout | 所有 release 訊息共用 `peer` | 加 `RELEASE_REASON` 區分 |
| `remote motion 0/s` | 早期 `ClipCursor` 與 Raw Input 關係未確認 | 實測 Raw Input 在 ClipCursor 下仍運作 |
| hook thread `SendInput` 失敗 | 低階 hook thread 直接注入被拒 | 分離 injector thread |
| injector `SetThreadDesktop` 後 `SendInput` 失敗 | 桌面 attach 反而讓注入失敗 | injector 不 attach；打到 active input desktop |
| service/client 在 Winlogon 無法注入 | 尚未有 SYSTEM/secure desktop 存取 | service + winlogon token + session agent |
| A→B 封包不到 | 不確定 | 仍需 VM/IT 驗證 |
| 只有一組 USB KVM，B 的滑鼠過不去 | B 當時是 client，P0 不捕捉 client 本地輸入 | 手動把 B 設 master；未來做 local takeover |
| release devtools/service 消失 | Apex One 刪除 | 分離 devtools/產品；改用 debug；正式版簽章 |
| 版本資源 link 失敗 | MinGW windres 是 32-bit，和 MSVC x64 衝突 | 改用 Windows SDK `rc.exe` 編譯 `.res` |
| image 0.25.10 無法編譯 | 需要 Rust 1.88，本機 1.86 | pin `image = 0.25.9` |
| clipboard-win trait 匯入錯誤 | 是 `Getter`/`Setter`，不是 `Get`/`Set` | 修正匯入 |
| abs-test 偶發失敗 | 實體滑鼠移動或 service 同時注入 | 加重試；改為手動測試，並在文件註明 |
| PowerShell 呼叫 exe 參數錯亂 | `& $exe @args` 在此環境有時把 exe 路徑當 argv[1] | 改用 `Start-Process -ArgumentList`；dist 腳本已這樣做 |

---

## 10. 目前 repo 結構

```
crates/
  lankvm-core/       # 幾何、佈局、共用型別
  lankvm-input/      # 邊界偵測、座標映射（純邏輯 + 測試）
  lankvm-net/        # P0 封包格式
  lankvm-platform/   # Windows probe/hook/injection/PoC
  lankvm-clipboard/  # 文字/圖片/CF_HDROP、監聽、postcard
  lankvm-files/      # 分塊複製、BLAKE3、atomic rename
  lankvm-agent/      # 產品骨架 probe/version
  lankvm-devtools/   # 開發測試工具（不散布）
  lankvm-service/    # Windows Service + SYSTEM session agent
assets/branding/     # Logo/icons
dist/                # v0.1-local 測試包
docs/                # 技術/測試/AV/研發歷程
```

---

## 11. 明天 VM 測試清單

1. 兩台 VM（Bridged 或同 Internal Switch）互 ping。
2. 解壓 `LAN-KVM-v0.1-local.zip`。
3. B（管理員）：

```powershell
Set-ExecutionPolicy -Scope Process Bypass
.\install-service.ps1 -ClientPort 45871
Get-Content C:\ProgramData\LAN-KVM\logs\session.log -Tail 20
```

4. B 防火牆（若有開）：

```powershell
New-NetFirewallRule -DisplayName "LAN-KVM P0 UDP 45871" `
  -Direction Inbound -Protocol UDP -LocalPort 45871 -Action Allow -Profile Any
```

5. A：

```powershell
.\lankvm-devtools.exe poc --role master --peer <B_IP> --port 45871 --edge right --seconds 180
```

6. 確認 A 出現：

```
[master] client online
```

7. B 按 `Win+L`，等：

```
input desktop -> Winlogon
Winlogon: injector worker installed
Winlogon: injector active
```

8. 推 A 的滑鼠過右邊界，測 B 登入畫面游標；測 Caps Lock。
9. B log 看：

```
Winlogon: input counts ... injected=N inject_fail=0
```

10. 測完 `.\uninstall-service.ps1`。

---

## 12. 尚未完成 / 建議下一步

| 優先 | 工作 | 說明 |
|------|------|------|
| P0 | VM 跨機 UDP | 目前唯一 blocker；乾淨 VM 應可過 |
| P0 | Winlogon 鍵盤完整測試 | Caps Lock 已在本機 Default 驗證；Winlogon 待 VM |
| P1 | 絕對定位接入 P0 | 目前 P0 Motion 是 dx/dy；`move_absolute` 已驗證 |
| P1 | 版面設定 UI | 左右/上下、多螢幕；P0 用 `--edge right\|left`，v1 用佈局畫布 |
| P1 | QUIC/TLS + mDNS + 配對 | 取代未加密 UDP |
| P2 | 跨機剪貼簿/檔案同步 | 本機引擎已完成；接傳輸層 |
| P2 | 拖放（OLE 虛擬檔） | 高難度 |
| P3 | Tauri UI / 安裝檔 / 自動更新 | 尚未開始 |
| P3 | 多螢幕/混合 DPI 實機 | 目前只有單螢幕 |
| P3 | macOS/Linux | 只有架構預留 |

---

## 13. 接手注意事項

1. **不要提交 token/密碼**。這個 repo 是 private，但仍不應放 secret。GitHub 認證用 `gh auth login` 或 `GH_TOKEN` 環境變數。
2. **不要用 release/dev-fast service 測試**；Apex One 會刪。用 debug 或乾淨 VM。
3. **service 是 LocalSystem**：只裝測試機；測完移除。
4. **P0 UDP 未加密**：不要放在不受信任網段。
5. **角色是手動的**：master 必須是「有實體鍵鼠」那台；不要把 client 的滑鼠當 master。
6. **Winlogon 注入由 injector thread 執行**：不要改回 hook thread 直接 SendInput。
7. **改 hook/injector 後要重新測 Default 與 Winlogon**；`inject_fail` 是最快指標。
8. **abs-test 要離線/靜止測**：實體滑鼠或 service 注入會干擾。
9. **build 後先看 `SHA256SUMS.txt`**；二進位 hash 會隨版本變。
10. **先讀 `docs/07-local-verification.md`**，再讀 `docs/06-service-login-poc.md`。

---

## 14. 常用指令速查

```powershell
# 建置
cargo build -p lankvm-devtools -p lankvm-service -p lankvm-agent

# 測試
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# 單機
.\target\debug\lankvm-devtools.exe probe
.\target\debug\lankvm-devtools.exe abs-test
.\target\debug\lankvm-devtools.exe clipboard-test
.\target\debug\lankvm-devtools.exe clipboard-watch --seconds 15
.\target\debug\lankvm-devtools.exe file-test --source <file> --dest <dir> --overwrite

# Service
.\target\debug\lankvm-service.exe install
.\target\debug\lankvm-service.exe stop
.\target\debug\lankvm-service.exe uninstall
Get-Content C:\ProgramData\LAN-KVM\logs\session.log -Tail 30

# 本機 Winlogon 測試
.\target\debug\lankvm-devtools.exe local-winlogon-test --delay 15 --motion 300
```

---

## 15. 結論

目前已經把「**Windows 服務 + SYSTEM session agent + Winlogon 桌面 + 滑鼠/鍵盤注入**」這條最難的技術路徑打通，並且完成剪貼簿/檔案的本機引擎。唯一還沒打通的是 **A→B 的 UDP 網路路徑**，而 Windows 防火牆已排除，最可能是 Apex One/EDR 或 VM 網路政策。

明天在乾淨 VM 上，先確認 `client online`，再確認 `Winlogon: injector active`，就能完成跨機登入畫面控制。之後才進入 QUIC/TLS、配對、跨機剪貼簿/檔案、UI。

---

## 16. 2026-10-29：1.1.7 data-port 修正

公司環境升級 1.1.6 後出現「client 引擎（SYSTEM 服務）未就緒」，配對與剪貼簿正常，但滑鼠無法穿越。追查結果：

- app 的健康檢查是 Ping `127.0.0.1:45872`，等 `Pong d=1`
- service 只有在讀到 `client_port` 時才會帶 `--client --port` 啟動 session agent
- 1.1.6 的 `Config::default()` 是 `client_port: None`
- 舊 `C:\ProgramData\LAN-KVM\config.txt` 是 `client_port=45871`（app 的 control port，不是 data port）
- Inno Setup 的 config 使用 `onlyifdoesntexist`，升級時不會覆寫舊 config

因此 service 要嘛完全沒有 45872 listener，要嘛去搶 app 的 45871；app 永遠認為 service 不在，`session_start` 被忽略。

1.1.7 修正：

- `Config::default()` 改成 `client_port=45872`
- config 缺失/無效 → 45872
- 舊值 45871 → 自動遷移成 45872
- Inno installer 的 config 改成升級時覆寫
- 自解壓 setup 記錄 config 寫入成功/失敗
- 修正 clippy raw pointer 警告

驗證方式：`Get-NetUDPEndpoint -LocalPort 45872` 必須由 `lankvm-service` 持有，45871 由 `lankvm-app` 持有。詳細 release notes 見 `docs/release-notes-v1.1.7.md`。

---

## 17. 2026-10-29：1.1.8 紀錄輪替

使用者問「連線的 log 會無限長大嗎」。實際量測：`session.log` 8 天累積 250 KB（43 次 agent 重啟），
閒置 24/7 約 1.6 MB/天，受控中約 4 MB/天。成長慢，但沒有上限，而且 `/api/logs` 會把整個檔案
讀進記憶體再整包送出，log 大時收集會變慢甚至 timeout。

1.1.8 修正：

- 新增 `lankvm-platform::logfile`：每寫 1 MiB 檢查一次大小，超過上限就 rename 成 `.1`，
  舊世代往下移。多 process 同時寫入時 rename 失敗會在下一次重試。
- `session.log`／`service.log` 5 MB × 3 代；`app.log` 2 MB × 3 代；`engine.log` 8 MB × 1 代。
- `engine.log` 在每次 engine 啟動時輪替（engine 直接寫檔，不走 pipe，避免 log I/O 影響輸入延遲）。
- 收集紀錄：每檔只帶最後 2 MB、打包與接收都改為串流、整包上限 64 MB。
- UI 顯示紀錄檔大小與合計，新增「清除紀錄」（`POST /api/logs/clear`）。
- `/api/state` 的 `engine_log` 改為只讀最後 64 KB。

實測（本機）：`/api/state` 回報 340 KB；`/api/logs/clear` 成功刪除 `app.log`、`service.log`、
`session.log`，服務數秒內重建檔案。

注意：`C:\ProgramData\LAN-KVM\logs` 的檔案由 SYSTEM 建立，部分機器上一般使用者只能刪除、
不能覆寫；如果清除失敗，UI 會顯示 Windows 的錯誤訊息，需要以系統管理員身分處理。
詳細說明見 `docs/16-log-retention.md`。
---

## 18. 2026-10-30：1.1.9 開機 panic

使用者回報「這一版滑鼠感覺有極微小卡頓」，收集紀錄後發現兩件事：

1. 1.1.8 的 log 輪替在該機器上一次都沒執行（沒有任何 `.1` 檔；`app.log` 28 KB、
   `session.log` 1.6 MB、peer `engine.log` 3.5 MB，都遠低於上限），且 log 呼叫不在
   每個滑鼠事件上，因此判定卡頓不是 log 機制造成。
2. 真正找到的 bug：每次開機 service 會 panic 兩次，約 30 秒後才穩定。

根因：`service.rs` 用 `Instant::now() - Duration::from_secs(30)` 讓第一次啟動嘗試立即發生。
Windows 的 `Instant` 是開機後的計數，開機未滿 30 秒時相減 underflow → panic。
service 是開機自動啟動，所以每次開機必踩；第 184 行的 `- 5 秒` 同理。

1.1.9 修正：

- `last_attempt` 改為 `Option<Instant>`（`None` = 從未嘗試 = 立即執行）
- 健康檢查失敗時設回 `None`，立即重啟 session agent
- 新增 `retry_due()` 與兩個單元測試
- 開機後 session agent 立即啟動，不再等 30 秒

排查時也確認了兩台機器實際走**有線**（172.16.12.51 在 Realtek PCIe GbE、1 Gbps），
Wi-Fi 只是同時存在的次要介面，因此前一版推測的 Wi-Fi 省電不是本次卡頓來源。

詳細 release notes 見 `docs/release-notes-v1.1.9.md`。
---

## 19. 2026-11-05：1.1.10 邊界切換失效

使用者回報：開一個寬度貼齊螢幕的程式後，游標推到邊界不會切到另一台，點一下工具列才恢復。

11/5 的 bundle 顯示：master 在 11:31:00–11:33:26 之間**完全沒有** `remote control ON`，
心跳與 rtt 正常、client 全程 `controlled=false`。所以不是被彈回來，是邊界偵測沒觸發。

根因：`poc.rs` 用 `OnceLock` 把虛擬桌面範圍在 engine 啟動時快取一次，`at_edge` 卻要求游標
到達那個固定座標。engine 啟動後只要有全螢幕程式、解析度切換或螢幕增減，這個座標就到不了，
推真正的邊界也永遠不會觸發；點工具列離開全螢幕、模式回到原狀後才恢復。

1.1.10 修正：

- 每個 raw input 事件即時讀 `virtual_bounds()`（成本可忽略），不再使用快取值
- 心跳比對範圍，變更時記錄並重設邊界累計
- `do_release` 也用即時範圍
- 新增診斷：`edge push blocked`（游標、範圍、clip、前景類別、左鍵、累計，3 秒限流）
- `[net]` 統計新增 `raw=N/s`，可區分輸入中斷與邊界判斷錯誤

詳細說明見 `docs/release-notes-v1.1.10.md`。
---

## 20. 2026-11-05：1.1.11 回程高度診斷

1.1.10 加上「回到離開對方時的高度」後，使用者回報大多正確，但偶爾會回到當初進入的高度：
「上進、下回，卻回到上方；下進、上回，卻回到下方」。這個現象正是 master 沒收到 exit
高度、退回原本被釘住的游標位置。

1.1.11 只加 log，不改行為：

- client（service agent）
  - `switch: ... ratio=... bounds=...`
  - `inject Switch ... -> (x, y)`
  - `cursor at entry edge -> release (virtual_x=..., edge=..., y=..., ratio=...)`
- master（engine）
  - `[net] release reason=... b=... flags=0x...`（看 flag `1<<8` 與 b 是否有值）
  - `[master] cursor returned at y=... (client exit height ...%)`

判讀：master 若是 `b=-1` / `flags=0x0` → client 沒送高度；若 b/flags 正常但 y 與 client 的
y 不同 → 換算或 warp 有問題。詳細說明見 `docs/release-notes-v1.1.11.md`。
---

## 21. 2026-11-05：1.1.12 回程位置收尾

1.1.11 的雙端 log 證實：8 次交班全部精確（client y == master y，每個 Release 都帶
`flags=0x100` 與 b），整份 log 的 53 次回程沒有任何一次回到進入高度。也就是「目標位置」
本來就是對的。

1.1.12 處理視覺上的殘留問題：`do_release` 原本先 `restore_cursor()`（顯示游標）再
`SetCursorPos`，游標可能先出現在被釘住的邊緣位置才跳到目標；改成先 warp、最後才顯示。
另外 log 加上 warp 後實際位置（`at=Some(Point {...})`），若 `at` 與 `y` 不同就是
`SetCursorPos` 被限制。

詳細見 `docs/release-notes-v1.1.12.md`。

---

## 22. 2026-11-06：1.1.13 回程邊界可靠度

1.1.12 之後使用者回報：在被控端操作一段時間後，推邊界常常回不去，要試很多次才偶爾成功。
log 顯示 78 次切換全部都有對應的 Release（`b`、`flags=0x100`），代表交班與高度都沒問題，
卡住的是 client「何時送出 Release」。

根因：client 用 `virtual_x`（取得控制以來所有滑鼠位移的累加）判斷回程。這個總和不是游標
位置：注入的移動會經過滑鼠加速，而撞到螢幕邊緣後游標停住、位移仍持續累加。於是總和會偏移
（通常是正值）。回程要求總和 < `-release_px`；在邊界推的量大於偏移量才會過關，退回重試
又把同樣的量加回去，所以每次重試都從同一個值開始、沒有進展。

1.1.13 修正：

- `lankvm-input` 新增 `ReturnPush`：只累計「游標貼在進入邊界」時的向外位移
- 向內移動或游標離開邊界就歸零；仍要求連續 2 個封包與 `release_px`
- 回程 log 改印 `push=` 與 `cursor=`
- 4 個單元測試（偏移、重試、向內、垂直移動）

詳細見 `docs/release-notes-v1.1.13.md`。

---

## 23. 2026-11-16：1.1.14 Excel 表格剪貼簿

使用者回報：USB KVM 可以框選 Excel 表格複製、到另一台貼上仍是表格格式，LAN-KVM 貼上卻變成
一堆純文字。

根因：`lankvm-clipboard::read_supported` 先讀 `CF_UNICODETEXT` 就回傳。Excel 複製範圍時
同時提供 `HTML Format`、`Rich Text Format`、`XML Spreadsheet`，但只有純文字被傳送。

1.1.14 修正：

- `lankvm-clipboard` 新增 `NamedFormat` / `ClipboardContent::Rich`，以
  `RegisterClipboardFormatW` + `GetClipboardData` 讀取三種富格式原始 bytes
- 依 `EndHTML`、RTF 最後一個 `}`、XML 最後一個 `>` 修剪 payload，避免 GlobalSize 的
  配置器殘留
- 寫入端在同一次 `EmptyClipboard` 後寫入 `CF_UNICODETEXT` 與所有富格式
- `clipboard_sync` 新增 `Frame::Rich`（接在既有 variant 之後，協定版本不變）
- 富格式上限每種 48 MB、合計 64 MB
- 瀏覽器複製圖片（HTML + bitmap、無 RTF/XML）仍走圖片路徑，避免小畫家貼不上

本機以 Excel COM 驗證 3×3 表格：框線、粗體、填色、`0.00` 數字格式與範圍在
`read_supported` → `write_supported` → 貼上後全部保留。

詳細見 `docs/release-notes-v1.1.14.md`。

---

## 24. 2026-11-18：1.1.15 目錄剪貼簿

使用者回報：在 Explorer 複製整個資料夾，到另一台沒有反應。

根因：`build_frame` 只接受 `meta.is_file()`，遇到目錄就寫
`clipboard files: skipping non-file` 後跳過；若整個選取只有目錄，最後以
`no readable files` 結束，完全不會送出。

1.1.15 修正：

- 新增 `Frame::Tree(Vec<WireEntry>)`：`WireEntry { path, data }`，`path` 是相對於
  選取根的路徑（`/` 分隔），`data` 為 `None` 代表目錄
- 遞迴掃描保留子資料夾、空目錄與相對結構；同名根目錄自動變成 `name (2)`
- 跳過目錄 symlink／junction（directory reparse point），避免連結造成無限遞迴；
  雲端檔案（file reparse point）仍會讀取。上限：深度 32、5,000 個項目、128 MB
- 接收端逐段 sanitize，拒絕 `..`、磁碟機前綴與絕對路徑，再寫入暫存 bundle
- 以 CF_HDROP 指向 bundle 內的根項目，Explorer 貼上即建立同樣的目錄樹
- 新增 5 個單元測試：巢狀結構／空目錄、同名根、接收結構與路徑逃逸、wire tag 與
  fingerprint

`Tree` 接在既有 frame 之後（tag 5），舊版對方會解碼失敗並寫 log；文字／圖片／檔案不受
影響。兩台都要 1.1.15 才能複製目錄。

詳細見 `docs/release-notes-v1.1.15.md`。

---

## 25. 2026-12-04：1.1.16 目錄貼上修正

使用者回報：1.1.15 在 B 複製目錄後，A 端的 Explorer「貼上」反灰。A 端 log 已確認收到
`tree` frame、成功解碼並寫入 `%LOCALAPPDATA%\LAN-KVM\clipboard\<時間>\`，所以問題不在
傳輸或解碼，而在剪貼簿內容本身。

根因：1.1.15 接收端只寫入裸 `CF_HDROP`。Windows 11 的 Explorer 在決定「貼上」是否可用時
會參考一起提供的 shell 格式（`Shell IDList Array` 等）；只有 `CF_HDROP`、且內容是目錄時，
即使路徑存在，選單仍可能保持停用。

1.1.16 修正：

- `write_files` 改走 `SHCreateDataObject` + `OleSetClipboard` + `OleFlushClipboard`，
  產生與 Explorer 自己複製相同的 `DataObject`、`Shell IDList Array`、`CF_HDROP`、
  `FileName`／`FileNameW` 與 `Ole Private Data`
- flush 後放開 OLE，剪貼簿仍可正常貼上
- 執行緒沒有可用 OLE apartment 時，退回原本清空後寫 `CF_HDROP` 的路徑
- 空清單直接拒絕，不再留下空剪貼簿
- 接收 log 附加實際寫入的格式清單，方便回報時判斷

本機以 `clipboard-files` 驗證格式清單，並透過 Explorer 的 Paste verb 貼出完整目錄樹
（含空子目錄）；單一檔案路徑仍正常。

詳細見 `docs/release-notes-v1.1.16.md`。

---

## 26. 2026-12-04：1.1.17 目錄串流傳送

使用者回報 1.1.16 仍貼到舊內容。新的 log bundle 顯示 A 確實收到並套用了 tree frame
（含 `DataObject`、`Shell IDList Array`、`CF_HDROP`），所以 1.1.16 的 shell 剪貼簿是
正確的。真正的問題是：

- 測試目錄 `D:\90_Develop\...\Rust重製` 是 3.37 GB／10,305 個檔案
- 舊版 tree frame 上限 128 MB／5,000 個項目，只送出前 128 MB
- 為了走完整棵樹，掃描花了約 30 秒並寫了 6,020 行跳過 log
- 使用者在接收端套用完之前就貼上，看到的還是上一個剪貼簿（安裝檔）

1.1.17 改成串流：

- 新增 `Frame::TreeStart(TreeManifest)`、`TreeChunk(Vec<u8>)`、`TreeEnd`、
  `TreeAbort(String)`，接在既有 tag 之後（6-9）
- `TreeManifest` 只含路徑、目錄旗標與檔案大小；檔案內容以 1 MiB chunk 依序傳送
- 接收端直接寫入 bundle，收到 `TreeEnd` 並驗證位元組數後才發佈剪貼簿；中斷會刪除半成品
- 上限改為 16 GB／200,000 個項目、深度 32；不再因 128 MB 而默默送出殘缺目錄
- 掃描只記錄前 10 個跳過項目，其餘以一行總結，避免大量 log 拖慢掃描
- 120 秒內相同 manifest 不重送；剛套用的 tree 不會回送
- 512 MB 以上完成時顯示系統匣通知；過大或失敗也會提示
- 新增 TCP loopback 測試：含 2.5 MB 檔案（三個 chunk）的巢狀目錄可完整還原

相容性：目錄複製需要兩台都是 1.1.17；1.1.17 接收端仍可解碼 1.1.15／1.1.16 的舊 tree。

詳細見 `docs/release-notes-v1.1.17.md`。

---

## 27. 2026-12-04：1.1.18 目錄傳送進度視窗

使用者回報 1.1.17「一樣的結果」，並問「如何知道 B 的複製完成、可以在 A 貼上」。
新的 log 證明串流本身成功：

```
[01:44:07] clipboard tree: receiving 10835 files, 3499 dirs, 3679.7 MB
[01:45:51] clipboard tree: received 2050/3680 MB
[01:47:48] clipboard received: tree (...) [DataObject, Shell IDList Array, ...] (applied in 220.7s)
```

log 是在約 1.0 GB 時收集的，當時傳送尚未完成，所以貼上仍是上一個剪貼簿。問題不是傳輸，
而是**沒有任何可見的完成指示**。

1.1.18：

- 新增 `progress.rs`：GDI 繪製的置頂、不搶焦點進度視窗，顯示標題、位元組數與進度條
- 接收與傳送每 128 MB 更新；完成變成「資料夾已接收／現在可以貼上了」並停留 9 秒、
  發出提示音；失敗顯示紅色進度條
- 視窗文字跟隨 app 語言（zh / en）
- 保留系統匣通知（512 MB 以上）與 `--progress-test` 診斷參數

詳細見 `docs/release-notes-v1.1.18.md`。

---

## 28. 2026-12-04：1.2.0 明確「以 LAN-KVM 傳送」

需求：一般複製／貼上不要改，也不要在本機複製資料夾時自動傳幾 GB；另外提供一個明確的
「以 LAN-KVM 傳送」動作，只有按下它才走串流。

Windows 限制（本機實測）：

- Explorer 貼上時只給剪貼簿 owner 約 1 秒渲染 `CF_HDROP`；延遲 1 秒可貼，3 秒以上失敗。
- Explorer 貼上不吃 `FileGroupDescriptorW` + `FileContents` 虛擬檔案，只會建立空目錄。
- 因此「貼上才下載」需要 WinFsp 虛擬磁碟或 SMB 分享；這一版改走「明確傳送」，避開
  兩者的系統改動。

1.2.0：

- 一般剪貼簿維持 1.1.15 行為（128 MB／200 檔、目錄 128 MB／5,000 項）
- 新增右鍵「以 LAN-KVM 傳送」與「傳送到 → LAN-KVM」
- `lankvm-app.exe --send-to <paths>` 透過 `POST /api/send-tree` 轉給常駐 app
- 350 ms 內的多次 verb 呼叫合併成一次
- 明確傳送使用 1.1.17 串流（16 GB／200,000 項），650 MB 單檔可傳
- 兩端顯示 1.1.18 進度視窗，接收端完成才發佈剪貼簿
- 只保留目前剪貼簿 bundle；剪貼簿換內容或啟動時刪除舊 bundle，`.lankvm-partial`
  保護進行中的傳輸，超過一小時的殘留會清除
- 串流固定 1 MiB chunk，記憶體不隨檔案大小成長

詳細見 `docs/release-notes-v1.2.0.md`。

---

## 29. 2026-12-09：1.2.1 修正一般目錄複製

使用者回報 v1.2.0「複製一般大小的資料夾有問題」。

根因：1.2.0 把一般剪貼簿路徑改回 1.1.15 行為時，`build_frame` 只剩
`build_file_frame`；而 `build_tree_entries` 早在 1.1.17 改寫成串流時就被移除。
結果一般 Ctrl+C 複製目錄時：

```
clipboard files: skipping non-file ...\normal-folder
clipboard skipped: no readable files
```

完全不會送出。

1.2.1 修正：

- 補回 1.1.15 相容的 `build_legacy_tree_entries`／`collect_legacy_dir`／
  `add_legacy_file`：整包 `Frame::Tree`，上限 128 MB／5,000 個項目
- `build_frame` 遇到含目錄的選取時回到 `Frame::Tree`
- 新增單元測試：目錄 → `Frame::Tree`、單檔 → `Frame::Files`
- 串流（「以 LAN-KVM 傳送」）不受影響

詳細見 `docs/release-notes-v1.2.1.md`。

---

## 30. 2026-12-11：1.2.2 被控端按鍵同步

使用者回報在 B（被控端）操作時「單擊有時變成拖拉」、移動卡卡的。

根因：輸入走無重傳的 UDP。Button up 封包遺失、或在按下與放開之間控制權被收回時，
B 的滑鼠鍵會一直停在按下狀態，之後所有移動都變成拖拉。原本的 `InjectEvent::Release`
只釋放鍵盤按鍵，沒有釋放滑鼠鍵。

1.2.2 修正：

- `lankvm-net` 新增 `FLAG_BUTTON_STATE`（bit 9）：Motion 與 Ping 封包的 `c` 帶主控端目前
  按下的按鍵遮罩（左／右／中／X1／X2）
- 主控端在 hook 中追蹤實際按鍵，Switch 時用 `GetAsyncKeyState` 補齊跨邊界前已按下的鍵，
  控制結束時歸零
- 被控端 `ButtonSync`：遺失的 down 立即補按；up 只有在遮罩連續 250 ms 為放開後才釋放，
  **正常拖拉全程遮罩都維持按下，不會被瞬間打斷**
- injector（含 Winlogon helper）追蹤已注入的按鍵，在 Switch、Release 與退出時一律釋放
- 新增單元測試：立即按下、拖拉中不釋放、放開需 grace、遺失 down 會補上

詳細見 `docs/release-notes-v1.2.2.md`。

---

## 31. 2026-12-16：1.2.3 點擊順序修正

使用者回報：A/B 兩台經常第一次單擊沒效果；前景 Excel 項目要點第 2 次才 focus；
背景視窗標題列要點 2～3 次才到前景。log 顯示 RTT 1–3 ms、`inject_fail=0`、無網路停頓，
不是硬體或封包遺失。

根因：按鍵封包可能追上並超過最後一個移動封包。主控端 `sender_loop` 的移動是每 4 ms
合併送出，但 Button 事件一收到就立刻送；而最後一個 raw input 的 WM_INPUT 還排在
主執行緒佇列。被控端因此在**上一個游標位置**按下。1.2.2 的按鍵遮罩又在 Motion 前就先
按下，放大了問題。

1.2.3 修正：

- 主控端 `sender_loop` 在 Button／Wheel 前先 flush 待送移動，停 6 ms 讓主執行緒處理
  排隊中的 WM_INPUT，再 flush 一次才送按鍵
- 被控端 Motion 先 `submit(Motion)` 再處理按鍵遮罩
- 按鍵遮罩只負責「超過 250 ms grace 後放開卡住的按鍵」，不再用遮罩按下按鈕
- 明確 Button 事件去重；跨邊界時已按住的按鍵改由 Switch 後明確送出 Button
- 新增單元測試：明確按鍵去重、遮罩只放開不按下

詳細見 `docs/release-notes-v1.2.3.md`。

---

## 32. 2026-12-16：1.2.4 點擊暫留與按鍵重送

使用者回報 1.2.3 後成功率變高，但偶爾第一次點擊仍失敗。

log 顯示 RTT 1–4 ms、`inject_fail=0`，沒有 `SendInput` 失敗；控制中每 5 秒的 `[net]`
也正常。剩餘原因有兩個：

1. 主控端送出按鍵後，最後一個 raw input 的 WM_INPUT 可能仍在主執行緒佇列，
   移動封包在按鍵之後才送出；被控端立即注入就落在舊位置。
2. 網路短暫停頓時按鍵封包可能遺失；1.2.3 已停用遮罩補按，遺失的 down 就變成沒反應。

1.2.4：

- 被控端 `DelayedButtons`：明確按鍵事件暫留 8 ms，期間到達的 Motion 先 `submit`；
  Key／Wheel 前先 flush，保留順序
- 主控端每顆按鍵封包連送 3 份、共用同一個 `seq`；被控端 `ButtonSync::accept_button_seq`
  忽略重複與過期副本
- `flush_pending_motion` 只在真的送出移動時更新 `last_motion`，按鍵後剩下的移動下一個
  迴圈立刻送出，不再等 4 ms
- `[net]` 統計加入 `btn/pre/post`（主控端）與 `btnpkts/late`（被控端）供診斷
- 新增測試：按鍵序號去重、暫留視窗

詳細見 `docs/release-notes-v1.2.4.md`。

---

## 33. 2026-12-16：1.2.5 序號排序點擊與逐次診斷

使用者回報 1.2.4 後仍會偶發第一次點擊失效；新 log 顯示 RTT 1–4 ms、
`inject_fail=0`，被控端收到的按鍵封包約為主控端的 3 倍（698 vs 232，無封包遺失），
`post=0`、`late=7`。問題在被控端點擊暫留期間盲目套用移動：

1. 8 ms 內所有到達的移動都在點擊前套用，包含點擊後使用者已往下一個目標移動的封包，
   把點擊推到目標外。
2. 到期時已到達的移動封包可能還在 socket 緩衝區，先套用了按鍵。
3. 舊 `mask_since` 可能早於新的明確按下，讓過期 grace 提前放開新按鍵。

1.2.5：

- 被控端 `InputQueue` 以主控端封包 `seq` 排序 Motion／Button／Key／Wheel；Button 暫留
  8 ms，較小 seq 的移動排在點擊前，較大 seq 的移動等點擊後才套用
- 到期前用零逾時 `select`（`socket_has_data`）先讀完 socket 中已到達的封包
- `ButtonSync::button` 按下時設定 `last_mask` bit，遮罩轉為放開時重新起算 grace
- 兩端逐次記錄 `[click] seq=...`，主控端記 `pre/post`，被控端記游標位置、等待時間、
  距上次移動時間、前景視窗代號／class 與 `[click-move]`；`[net]` 新增 `late/hold`
- 新增測試：點擊前晚到移動排序、點擊後移動暫留、過期 grace 不釋放新按下

詳細見 `docs/release-notes-v1.2.5.md`。

---

## 34. 2026-12-16：1.2.6 實際注入診斷與桌面存取強化

使用者回報 1.2.5 後仍偶發第一次點擊失效，並提供 LINE 聊天列表案例。即時
`session.log` 顯示 3 次按鍵都有到被控端（`[click]` 齊全、`late=0 hold=0`、RTT 1–4 ms、
`inject_fail=0`），第一次點擊座標 (1337,410) 位於 LINE 聊天列矩形
(1126,356,305,71) 內，游標已靜止 90 ms；問題不在封包、順序或座標。

1.2.6：

- `windows.rs`：注入事件 `dwExtraInfo` 由 `LKVM` 改為 0；新增 `click_context()` 記錄
  游標、游標下 child/root 視窗、前景／active／focus／capture 視窗與 GUI flags
- `worker.rs`：worker 的 `OpenInputDesktop` 先要求 `DESKTOP_JOURNALPLAYBACK`，失敗才退回
  原遮罩；注入執行緒在所有桌面都明確 `SetThreadDesktop`
- `worker.rs`／`winjector.rs`：每次 Button 注入記錄 `[inject] ... ok=... err=...`
- `net.rs`：`[click]` 改用 `click_context()` 相同欄位
- 新增 `docs/release-notes-v1.2.6.md`

詳細見 `docs/release-notes-v1.2.6.md`。

---

## 35. 2026-12-16：1.2.7 移除矯枉過正延遲層、直接 FIFO 注入與絕對座標點擊

使用者詢問目前仍偶發第一次點擊失效、拖拉被打斷，是否為之前「莫名拖拉」的修正矯枉過正。
1.2.2 確實以「按鍵遮罩只負責放開＋250 ms grace」修好單擊變拖拉，這個保護保留；但
1.2.3–1.2.6 層層加上主控端每次按鍵 `sleep 4 ms`＋flush、被控端 8 ms 點擊暫留（連點擊後
移動一起卡住）、依序號重排、按鍵連送 3 份，讓點擊路徑變慢、狀態變多。1.2.6 log 已顯示
按鍵都到、座標／前景／active／focus／capture 正確、`SendInput ok=true err=0`，仍發生
主控端／被控端狀態不同步與延遲感知；成熟開源 KVM（Deskflow、Lan Mouse）則是直接以
低階 hook 擷取並 FIFO 注入，不堆這些計時補償。

1.2.7：

- 主控端 `mouse_hook` 按鍵／滾輪改 `PostMessageW` 到 raw input 視窗
  （`WM_LANKVM_BUTTON`／`WM_LANKVM_WHEEL`），與先前 `WM_INPUT` 共用同執行緒 FIFO
  訊息佇列；`handle_raw_input` 立即送 `Event::Motion`。sender 只合併佇列中連續 Motion，
  移除 4 ms sleep、`PENDING_DX/DY`、`MOTION_DIRTY`、`flush_pending_motion`。
- `lankvm-net` 新增 `PacketKind::Screen`（`a..d`=left/top/width/height）與
  `PacketKind::MotionAbs`（`a,b`=絕對 x,y，`c,d`=raw dx,dy）、`FLAG_BUTTON_POS`、
  `FLAG_MASK_INLINE`（MotionAbs flags bits 2..6 內嵌按鍵遮罩）。
- 主控端 `receiver_loop` 記錄 client bounds；sender 以絕對像素追蹤 `vx,vy`（clamp 在
  被控端 bounds），MotionAbs 帶絕對座標，Button 帶 `FLAG_BUTTON_POS` 與當下 `vx,vy`；
  進入控制時記錄 `pointer mode=absolute`（沒有 Screen 時退回 relative）。
- 被控端 `net.rs` 移除 `InputQueue`、`CLICK_SETTLE`、`socket_has_data` 與 `ClickDiag`
  的 8 ms 排程，收到即提交；Switch／Hello／Ping 回 `Screen`；MotionAbs 立即
  `MoveAbsolute`；Button 帶座標送到 injector；`[click]` 記 `target=(x,y)`／`rel`，
  `[net]` 改 `abs=<次數>`。
- `inject.rs` 新增 `InjectEvent::MoveAbsolute`、`InjectEvent::Button{pos}`；`remote_inject`
  影格改 24 bytes；`worker.rs` injector 合併連續 MoveAbsolute（只留最新位置），Button
  有 pos 時先 `move_absolute_exact`；`winjector.rs` 同步支援。
- `windows.rs` 新增 `move_absolute_exact`：絕對 `SendInput` 移動後以 `GetCursorPos`
  驗證，必要時 `SetCursorPos` 修正 1 px 正規化誤差。
- 保留 250 ms release-only 遮罩 grace、控制結束／桌面切換／Shutdown 釋放按鍵。
- 版本號 1.2.7、installer `LAN-KVM-Setup-1.2.7.exe`（3,166,986 bytes，
  SHA256 `8CF80BD146291F98FCAC1A1A2585504DC9D4FC6E197D380C8F5CB907C80A565A`）。
- 新增 `docs/release-notes-v1.2.7.md`，更新 README、dist README、docs 11、13。

詳細見 `docs/release-notes-v1.2.7.md`。
