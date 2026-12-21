# 开发状态

最后更新：2026-12-21 · 对应版本 `v0.6.3` · 目标机型 小米 15 Ultra（`xuanyuan`）

这份文档记录**当前进度、已知问题、下一步**，供换机器继续开发时快速接上。
可复用的硬知识（踩过的坑、机制、红线）在
[`.mimocode/skills/xuanyuan-recovery/SKILL.md`](../.mimocode/skills/xuanyuan-recovery/SKILL.md)，
开工前请先读那份。

---

## 一、这一版包含什么

`v0.6.3` 在 `v0.6.2` 之上加了两个能力：

1. **蜂窝数据通话** —— modem 拉起、SIM 读取、网络注册、建立呼叫、拿到 IP 与默认路由。
2. **充电** —— 抬高 USB 输入电流，让 recovery 运行时电池不掉电。

代码结构：

| 位置 | 作用 |
| --- | --- |
| `crates/skyward-net/src/qmi.rs` | QMI over QRTR 协议层 |
| `crates/skyward-net/src/ipa.rs` | IPA 过滤规则与路由表（`/dev/ipa`） |
| `crates/skyward-net/src/rmnet.rs` | 扩展 netdev ioctl（`0x89fd`）与 rtnetlink |
| `crates/skyward/src/cellular.rs` | 固件挂载、modem 拉起、SIM、注册、呼叫、链路 |
| `crates/skyward/src/charging.rs` | USB 输入电流（直写 + votable 投票） |
| `devices/xuanyuan.toml` | 新增 `[modem]`、`[charging]` 段 |

---

## 二、当前状态

在 `OS4.0.5.0.XOACNXM` 上实测：

| 环节 | 状态 |
| --- | --- |
| modem 经 remoteproc 拉起 | ✅ |
| 固件挂载（modem 镜像 / IPA 镜像分别到位） | ✅ |
| EFS 程序（`rmt_storage` / `tftp_server`） | ✅ |
| SIM 读取、网络注册（5G NR）、PS 域附着 | ✅ |
| APN 从卡读取（`0x2c`，不硬编码运营商） | ✅ |
| IPA 端点、mux 绑定、呼叫建立、连接态 | ✅ |
| 拿到公网 IP、默认路由、DNS | ✅ |
| rmnet 链路 + 地址 + 路由 | ✅ |
| **上行（发得出去）** | ✅ `hw_tx`/`tx_compl` 随流量增长 |
| **下行（收得回来）** | ❌ `wan_rx` 恒 0，modem 未向 IPA 交付任何包 |
| **USB 输入电流** | ⚠️ 投票写入与回读正常，但端口实际只供给约三分之一 |
| 整机复位 | ✅ 已消除（`remoteproc recovery=enabled` + 禁止重载 IPA + 不卸载 WLAN 驱动） |

---

## 三、已知问题与下一步

### P1 下行 0 包（阻塞「蜂窝可用」）

**已排除**：固件缺失、握手失败、报文解析错误、过滤/路由表未建立、接口名不对。

**现状**：`ipa_dflt_wan_rt` 的 `tbl_ref` 已从 0 变为 2（v4/v6 各引用一次），
`invalid rt tbl addr` 已消失，说明表已下硬件；但 `hw_stats/drop` 里
`APPS_WAN_CONS drop_packet_cnt = 0` —— 不是被丢，而是**根本没到**。

**下一步（按优先级）**：

1. 在 **Android 侧**把数据通话拉起来，dump 它的 `ip4_flt` / `ip4_rt`，
   与 recovery 侧逐条 diff。Android 上 `ipacm` 是正常工作的，它的表就是
   正确答案，能直接看出还缺哪一步（`ADD_HDR_PROC_CTX`、NAT、mux 额外配置等）。
2. 检查 `IPA_SET_MTU` 这条通知链。stock 栈会发（`msg` 表里 `W:11 R:11`），
   我们发 0 次。它发往用户态 `ipacm` 而非 modem，但可能触发后续配置。
3. 注意 `PUT_RT_TBL` 返回 `EINVAL`（`ipa_put_rt_tbl:2154 lookup failed`），
   导致 `tbl_ref` 每次 dial +2 泄漏。不影响功能，但要修。

### P2 蜂窝的稳定性

- modem 会**自行重启**（`Smart Transmit License Check Failure` 一类固件断言），
  接口生命周期只有 2–4 分钟。注册轮询已能扛过重启，但呼叫会被拆。
- `--dial` 进程退出后数据通路即被拆除。**要做成可用功能（含 UI），
  必须有一个常驻进程保持呼叫与链路**，不能靠一次性 CLI。

### P3 充电

**结论（2026-12-21 真机判定）：投票在写、电池仍不进电。** 以真机观察为最终答案，不再用单次采样
数据推翻它——界面和日志都显示投票写入并回读成功，手机就是不充电。

- votable 投票机制已正确实现（根目录与节点靠发现，成功判据看端口电流与电量）；`charge --report`
  在 recovery 里可用，`buck_5v_ich` 一类节点的有效值是 900。
- 但 recovery 域里 `usb/current_now` 读到 **0 µA**、`input_current_limit` 读不到供给源；Android 里
  同一节点能读到约 890 mA。**这条判据在 recovery 里本身可能就不成立**，先修它再谈充电有没有生效。
- 旧记录「端口报 900mA、实测只给约 344mA、`capacity` 不动」仍然成立，**没有被 2026-12-21 的改动
  改善**（那次改动只解决开机卡顿，见 [verification.md](verification.md#5-真机验证build-5)）。
- **需要一次「插原装充电器」的对照实验**才能判定这是软件问题还是端口供流限制。
- 已在 `kirklin/skyward` 提交 issue #141 与 PR #142（PR 待上游处理）。

### P4 UI 与双卡

- 蜂窝页面直接复用 `skyward-odin` 的界面，不要重写。
- 双卡适配（subscription 切换、两槽分别拨号、APN 按卡区分）排在 UI 之后。
- 注意：当前蜂窝验证以 **SIM1** 为准，`--subscription` 默认 1。

### P5 支线：KSU / Magisk（与上面并行，不是主进度）

P1–P4 是主线。root 这条支线（[magisk.md](magisk.md)、[sukisu.md](sukisu.md)）同期在推进，
**与主线并行**，改它不影响蜂窝与充电的结论，也不要拿它覆盖上面的状态。真机上当前 root 由
SukiSU 的预烘焙镜像提供：`/data/adb/ksu` 在、`/data/adb/magisk` 无，互斥完好
（见 [verification.md](verification.md#5-真机验证build-5)）。手工 LKM 那条路为什么走不通，
结论记在 [sukisu.md](sukisu.md#9-手工-lkm-支线为什么-stock-内核上不可行)。

两条已知问题：

- **更新检查：匿名 403，带 token 200。** `api.github.com` 的 `releases/latest` 从本机出口
  匿名请求被拒（`SukiSU-Nova` 与 `topjohnwu/Magisk` 都一样），带 token 才是 200。代码不是
  bug；差别只在产物：CI 的镜像匿名，本机 `_andrel_token.sh` 的镜像带 token。
- **fork 的 `v0.6.2` release 停在 `bedecf2`（早期 KernelSU 版）。** 所以即使过了 403，
  「检查更新」拿到的也不是当前这个 Magisk + SukiSU 版；要新镜像只能本地重新构建，不要指望
  release 通道。

---

## 四、验证方法

```sh
# 三项门禁（必须在 WSL 里跑，Windows 原生编不了）
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo ndk -t arm64-v8a --platform 30 clippy --locked --workspace --all-targets -- -D warnings

# 环境自检
sh scripts/check-env.sh
```

真机上：

```sh
ln -s /system/bin/recovery /tmp/skyward
/tmp/skyward cellular --probe      # 拉起 modem，报告什么注册上了
/tmp/skyward cellular --dial       # 读 SIM、等注册、起呼叫
/tmp/skyward cellular --status     # 链路、地址、路由
/tmp/skyward charge --report       # 充电器报什么、哪些可以投票
```

判据要点（详见技能文档）：

- 验证蜂窝**必须绑接口**：`toybox ping -I rmnet_skyward ...`。
  `wlan0` 的 metric 0 永远压过蜂窝的 30000，plain ping 通过说明不了任何事。
- 验证下行看 **`rmnet_skyward` 的 rx 计数**，不要看 `wan_rx`（假指标）。
- 验证充电看 **`usb/current_now` 与 `capacity`**，不要看 `battery/current_now`（符号会翻转）。

---

## 五、环境与工具链

| 项 | 位置 / 说明 |
| --- | --- |
| 构建环境 | WSL（Ubuntu 24.04），`~/.cargo/bin`，NDK 在 `~/android-ndk-r29` |
| 产物 | WSL 侧 `target-skyward-sync/aarch64-linux-android/release/skyward`（Windows 侧 `target/` 可能是陈旧产物） |
| adb / fastboot | 主机侧安装路径为准，用 `-s <serial>` 指定设备 |
| token | **不随仓库同步**，每台机器本地放一份，构建时以环境变量注入 |
| WSL DNS | 每次重启失效，见技能文档里的修复命令 |

换机器接续的规矩：

1. **开工 `git pull --ff-only`，收工 `git push`。**
2. 未完成的工作用 **WIP commit 推到分支**（`git stash` 是本地的不跨机）。
3. 切换机器前把手机**重启回 Android**，并在这里更新状态。
