# 开发状态

最后更新：2026-12-25 · 对应版本 `v0.6.3` · 目标机型 小米 15 Ultra（`xuanyuan`）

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
| **下行（收得回来）** | ❌ 未通（2026-12-25 实测）：判据已定为 `rmnet_skyward` 的 `rx_packets` delta，仍恒为 0。AP 侧规则摆放已确认无误，见 P1 的 2026-12-25 更新 |
| **USB 输入电流** | ⚠️ 投票写入与回读正常，但端口实际只供给约三分之一 |
| 整机复位 | ⚠️ 原来那类复位（`remoteproc recovery=enabled` + 禁止重载 IPA + 不卸载 WLAN 驱动）已消除；但**每轮 `--dial` 结束约 88 s 仍会整机复位**，2026-12-25 取证为「内核没参与关机的硬件级复位（看门狗/PMIC）」，见 [reboot-forensics.md](reboot-forensics.md) |

---

## 三、已知问题与下一步

### P1 下行是否真的坏了（原判据已被证伪，未证实）

> **2026-12-23 更新**：这一节的结论已被实机推翻一部分，最新取证与下一步见
> [handoff-20261223-p1.md](handoff-20261223-p1.md)。要点：过滤规则装 pipe 2 与
> pipe 6（后者与 Android 一致）**两次都是 0**；`IPA_IOC_ADD_RT_RULE` 已实现并让
> `ipa_dflt_wan_rt` 指向 `ep:22`（与 Android 硬件表一致），**下行仍为 0**；而
> `ipa/stats` 不列任何 CONS pipe → 方向转向「modem 没把下行送进 IPA」。

> **2026-12-25 更新（第 16 轮，最新）**：取证与结论见
> [cellular-downlink-results.md §10](cellular-downlink-results.md)。
> 本轮从驱动问出了完整的 client→pipe 表（`52 Q6_WAN_PROD`=端点 12 是下行入口、
> `35 APPS_WAN_CONS`=24、`34 APPS_WAN_PROD`=2、`53 Q6_WAN_CONS`=22），据此纠正了两条旧说法：
> **① 端点 10 不存在**——下面提到的「`ep:2` 与 `ep:10` 上各 14 条」是 Android 侧的编号，
> 不能照搬到 recovery；代码里"找持有端点 10 的 client"的探测已作废。
> **② `rules in HW = ` 这个数不能当判据**——本轮它报 0，而驱动 dump 里规则明明在
> （`ep_idx:12 rule_idx:0 act:0 rt_tbl_idx:12`），是我们自己解析器的误报。
> 现在的状态：过滤器在端点 12、动作 0、指向内核建的 `ipa_dflt_wan_rt`（→ 35 + qmap 头），
> 全程 0 条 `IPAERR`，**下行仍 0，modem 自数收发双向都是 0** → 问题在 modem 侧。
> 另外本轮把"把下行路由给 client 53"的自建规则停用了（53 是 modem 的上行消费者，会形成回环）。

**已排除**：固件缺失、握手失败、报文解析错误、过滤/路由表未建立、接口名不对。

**原结论不成立。** 早前把下行判为「❌ 0 包」，用的是 IPA `stats` 里的 `wan_rx`
和 `hw_stats/drop` 里 `APPS_WAN_CONS` 的 `drop_packet_cnt`。在**正常工作**的 Android
数据通路上（`rmnet_data4` 已搬 1.74 GB 下行、rx 681165 包）实测，这两个数同样说明不了
任何事：

- 该链路同期 `hw_tx=466763`、`tx_compl=468620`，而 **`wan_rx=0`** ——
  健康链路上 `wan_rx` 也是 0，它不是下行判据。
- `hw_stats/enable_drop_stats` 的权限是 `--w--w----`（写专用），`cat` 直接回
  `Invalid argument`：drop 统计默认没开，`drop_packet_cnt=0` 毫无意义。
- 4 张表的 `tbl_ref` 全为 `0`，且 `Routing Table 8` 仍报
  `ipa3_rt_read_tbl_from_hw:2511 invalid rt tbl addr`：`tbl_ref` 与
  `invalid rt tbl addr` 都不能当判据。

所以 **recovery 的下行到底坏没坏，目前并不知道**。这一节从「已确认的故障」降为
「未证实的假设」：先按下面的判据重测，再谈改什么。

**正确判据**：`rmnet_*` 接口自己的 `rx_packets`
（`/sys/class/net/rmnet_skyward/statistics/rx_packets`，配
`toybox ping -I rmnet_skyward` 是否真收得到），**v4 与 v6 各测一次**。只有两个族都
收得到包，才能说下行通了。

**Android 侧对照（可复用的参照）**：

- 正常下行的过滤规则是 **`ep:2` 与 `ep:10` 上各 14 条**（`rule_id` 512–534、
  `prio` 0–22、`rt_tbl_idx` 3/4/2），全部 `pdn:0, set_metadata:0`。它们指向的
  hw 路由表 3/4 里只有一条 catch-all（`rule_id:254 prio:254 protocol:255 → dst ep:22`）。
  recovery 现在**每个地址族只有一条**，与这个结构差得很远。
- **头插入体现在路由规则的 `hdr_ofst[words]` 上，不在 debugfs 的 `hdr` 表里**：
  `COMRTBLLANv4`（`tbl_idx` 13）与 `WANRTBLv6`（`tbl_idx` 14）的规则是
  `hdr_ofst[words]:18`（例：`attrib_mask:00004008 dst:121 ep:33 rule_id:9 prio:1`），
  而 `ipa_dflt_wan_rt`（`tbl_idx` 12）是 `hdr_ofst:0`。**只往 `ipa_dflt_wan_rt`
  写规则 = 没有头插入。**
- `hdr_proc_ctx` 在本内核上**不存在**，实际文件名是 `proc_ctx`；`hdr` / `proc_ctx` /
  `ip4_nat` 读回零输出，内容取不到。
- 读表要记住：`ip4_flt` 的**软件视图不完整**（只剩 `ep:6` 两条），逐条 diff 必须用
  `ip4_flt_hw`；软件里的 `tbl_idx`（11–14）与过滤规则里的 `rt_tbl_idx`（2–6）
  不是同一个索引空间。

**下一步（按优先级）**：

1. ~~按上面的判据重测下行~~ **已结案（2026-12-25）**：`rmnet_skyward` 的 `rx_packets` delta
   连续多轮恒为 0，下行确实没通；判据就定死用它。
2. ~~`dmesg | grep "rules in HW = "`~~ **这条判据已作废（2026-12-25）**：它报 0 时驱动 dump 里
   规则明明在，是解析器误报。要确认规则在不在，直接看驱动打印的过滤表 dump
   （`ep_idx:<n> rule_idx:<i> act:<a> rt_tbl_idx:<t>`）。替代方向见
   [handoff-xuanyuan-cellular.md §六](handoff-xuanyuan-cellular.md)。
   （`PUT_RT_TBL` 的载荷已修：不再只发一个裸 handle，而是发与查询同构的 40 字节消息；
   该内核若仍回 `EINVAL`，只记一次日志、不再重试，每次 dial 泄漏 +2 不影响功能。）
3. 与 Android 侧对照逐条 diff（用 `ip4_flt_hw`，不是 `ip4_flt`）：规则条数、
   `rt_tbl_idx`，以及目标路由表的规则是否带 `hdr_ofst[words]:18`。
4. `IPA_SET_MTU` 只当**观测项**：它**没有 uapi**，我们发不了也不该发——它是驱动与 uC
   之间的内部消息。Android 上 `msg[39] W:54 R:54`、recovery 0 次，看 `ipa-stats` 里
   uC 是否 `UC READY` 就够，**不是待实现的功能**。
5. `WAN_UPSTREAM_ROUTE_ADD` 在 Android 上是 `W:0 R:0`，**recovery 不发它不算缺陷**，
   不用再追。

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
- 验证下行看 **`rmnet_skyward` 的 rx 计数**，不要看 `wan_rx`（假指标，健康链路上也是 0）；
  `drop_packet_cnt` 同理不能用（`enable_drop_stats` 默认没开，且写专用）。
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
