# xuanyuan 蜂窝下行 — 当前状态与结论

**最后更新**：2026-12-24（第 15 轮之后）。设备 `22ddc3a6`，小米 15 Ultra（xuanyuan / SM8750）。
**这是唯一的结论汇总。** 过程性细节在原始日志里，不在这里重复。
被推翻的结论一律标「已作废」并写明原因——不要复活它们。

> **关于本文件**：它从开发机工作面同步而来。文中所指的 `raw/` 目录（约 8.8 MB 原始日志，
> 66 个文件）**未纳入本仓库**——换机器时请从开发机一并拷过去，或按 §9 的文件名重新采集。

---

## 1. 一句话现状

**下行恒为 0，而上行其实也没通。** `hw_tx` / `tx_compl` 上涨只证明包离开了 AP 的 ring
（descriptor 写进 GSI、IPA 回了 `WRITE_DONE`），modem 自己的 `bearer-stats` 是 `tx_packets 0`——
它从没收到过包。所以丢包点在 **IPA 内部**，不是"下行路由选错"：这条链路在 recovery 里
从未被建起来。

> **本节的旧说法「上行通（包进了 IPA 硬件）」已作废**，依据见 §11.4；§11 还给出上行规则
> 因竞态从未装进硬件的具体代码路径。第 17 轮之后的现状读 §11。

---

## 2. 可依赖的事实

| 事实 | 证据 | 出处 |
|---|---|---|
| 呼叫能建立 | `connected: the CMNET ... rmnet_skyward holds <addr> /32`，`radio=lte` 或 `5gnr` | 各轮 run.log |
| 上行确实交给了 IPA | `rmnet_skyward tx_packets delta = 8~10`，`rmnet_ipa0` 同步增长 | 各轮 |
| 上行停在 IPA | `hw_tx` / `tx_compl` 有计数，`sw_tx=0` | 各轮 s2 |
| modem 双向都是 0 | `bearer-stats: rx_bytes 0 in rx_packets 0, tx_bytes 0 in tx_packets 0`（**8 次采样全 0**） | 各轮 |
| IPA 无已连接端点 | pipe 6 / 12 / 22 全报 `ipa __ipa_add_flt_get_ep_idx:1207 ep not connected ep_idx=N` | `raw/flt12-*`、`raw/act3-*` |
| 规则确实写进软件表 | `per-ep: {6:1}`、`rt_tbl_idx: {12:1}` | 同上 |
| IPA 平台驱动全部绑定 | `3e00000.qcom,ipa → ipa`、`soc:qcom,msm_gsi → gsi`、`soc:qcom,rmnet-ipa → rmnet_ipa3`，与 Android 一致 | 各轮 s1 |
| QMI 握手停在第 3 步 | dmesg 只有 `Sending QMI_IPA_INIT_MODEM_DRIVER_REQ_V01` / `... response received`，之后无任何 QMI_IPA 日志 | 各轮 |

### 必须记住的一处认知修正

那句 `pr_info("...response received")` 打印在 `ipa3_check_qmi_response()` **之前**。后者在 SM8750 源码里是
`ipa_qmi_service.c:516-546`，行为分两支：

- `rc < 0`（发送/超时层面的失败）→ **无论 `ipa_rmnet_ssr` 与否都打日志并返回 rc**；
- `rc >= 0` 但 QMI result 非零 → 只有 `ipa3_rmnet_ctx.ipa_rmnet_ssr` 为真才报错，
  否则**静默吞成 `return 0`**。

**所以那两行 dmesg 不能证明 modem 接受了第 1 步。**「没有 `IPAWANERR` = 成功」是错的——
准确说法是「QMI result 非零且 `rc` 非负时会被吞掉」。

> 行号以 SM8750 的 94.6 KB 版本为准。本机早前用过的那份 67 KB 版本行号不同，
> 且其中一条结论（`INIT_MODEM_DRIVER_CMPLT_REQ` 重复注册两次）**在 SM8750 上不成立**——它只注册一次。

---

## 3. 已排除的假设（别再试）

| 假设 | 为什么排除 | 出处 |
|---|---|---|
| `/sys/bus/mhi` 设备没被创建 | IPA↔modem 不走那个 MHI（那是 WiFi 芯片 `cnss2` 的，PCIe `00:01:00.0`）。Android 上 `mhi` 的 holders 里没有 `ipam`，`ipam` 的 holders 里也没有 `mhi` | `raw/mhi-probe*.txt`、`raw/android-mhi-sample.txt` |
| IP 地址解析错位 / 是垃圾 | 给 WDS `0x002D` 加了原始 TLV dump，7 个 TLV 按边界拆开完全自洽（49 字节）；Android 正常态同样拿 CGNAT 内部地址 | `raw/tlv2-*` |
| `DOWNLINK_PIPE=10` 应改成 22 | 用 `FLT_EP` 试过 pipe 22 和 pipe 6，同样 `ep not connected`。不是选错 pipe，是没有已连接端点 | `raw/flt12-*` |
| 过滤规则动作码 | `enum ipa_flt_action` 只有 4 项：routing=0、src_nat=1、dst_nat=2、exception=3，与硬件字段一一对应（三个独立源码树一致）。**代码原本的 0 是对的**；曾一度改成 3 并在设备上读回 `act:3`，**已回滚**。Android 那条 `act:3 rt_tbl_idx:-1` 是异常规则、走默认输出管道，不是我们这种命名路由表的规则 | `raw/act3-*` |
| SAR 守护进程缺失导致失败 | `/vendor/bin/qsap_sensors` 在 recovery 能启动但随即退出：`FATAL: could not find sensors QMI service`（缺 sensor HAL） | `raw/qsap-*` |
| Smart Transmit assert 导致下行 0 | 有一轮完整跑完**没有** assert，下行仍为 0。它是间歇性副作用 | `raw/sar-*` |
| 抬高 IPA 日志级别能看 QMI result | 无模块参数；`ipc_logging/ipa` 含 `qmi` 的行数在**正常 Android 里也是 0** | `raw/android-ipa-knobs.txt` |
| MPM（MHI Prime）ring 从未被配置 | **recovery 与 Android 完全相同**：`RING_SIZE_DL=16`、`RING_SIZE_UL=6`、`TETH_AGGR_SIZE=24`、`UC_THRESH=4`、`hw_type=24`，三个阶段快照都是这个值 | `raw/mpm-run.log` |
| MHI proxy 链（`MHI_READY_IND` → `MHI_ALLOC_CHANNEL` → 建链） | **这台手机不用它**：`ipa3_ctx->ipa_mhi_proxy` 唯一赋值点读 DT 的 `qcom,ipa-mhi-proxy`，默认 false；recovery 与 Android 的 DTB 里**都没有**这个属性，所以整条链的总闸关着 | `raw/android-dt-mhi.txt` |
| 判据：`wan_rx` / `mhip_gsi_stats` / `hw_stats/drop` / `active_clients` | 在**健康 Android 上同样是 0**（`active_clients` 实测是 1~2，旧记录写 0 是错的） | `raw/android-ipa-live.txt` |
| 判据：`ipa/msg` 表 | Android 正常态也全 `W:0 R:0`，无区分力 | `raw/android-ipa-knobs.txt` |

**唯一有区分力的下行判据是 `rmnet_*` 的 `rx_packets`。**

---

## 4. Android 侧的参照值（工作样本，用来对比）

| 项 | 值 |
|---|---|
| 蜂窝接口地址 | `rmnet_data2` = `100.118.56.77/32`（CGNAT `100.64/10`），**无显式网关** |
| 默认路由 | `default via 100.118.56.77 dev rmnet_data2 table rmnet_data2`（网关 = 自身地址，与 recovery 相同） |
| 路由方式 | 策略路由：`ip rule` 20+ 条 + per-interface 表；**main 表是空的** |
| 下行过滤规则 | `ep_idx:6 rule_idx:1 act:3 rt_tbl_idx:-1`（v4 与 v6 各一条） |
| IPA 客户端表 | 12 项，含 `WAN_COAL_CONS`(pipe 23)、`WAN_LOW_LAT_CONS`(32)、`WAN_LOW_LAT_DATA_CONS`(33)、`wdi`、`wdi_ctrl`；**蜂窝数据关闭时也常驻** |
| `con_clnt_bmap` | `0x11824657`（稳定，与呼叫状态无关） |
| `act_clnt` | 0~2 |
| MPM（MHI Prime）ring 配置 | `RING_SIZE_DL=16`、`RING_SIZE_UL=6`、`TETH_AGGR_SIZE=24`、`UC_THRESH=4`、`hw_type=24`（只读节点） |
| 模块 | `ipam`(4.5 MB, 26 holders) + `ipanetm`(16 KB) + `rmnet_*` + `gsim`；`mhi` 只被 `cnss2`/`qrtr_mhi`/`mhi_dev_*` 持有 |
| IPA debugfs | 48 个条目，**没有** `uc_stats` / `mhi_uc_stats` / `ep_mapping`（recovery 里也没有，不是差异） |

### `ipa_mhi_proxy` 确实在 `ipam` 里

`/proc/kallsyms` 有 94 行含 `ipa_mhi`，关键的是导出符号：

```
__ksymtab_ipa_mhi_start / ipa_mhi_connect_pipe / ipa_mhi_disconnect_pipe   ← 导出
ipa_mhi_wq_notify_ready / ipa_mhi_notify_ready_work                        ← 「通知就绪」的 worker
ipa_mhi_state_str / ipa_mhi_channel_state_str / ipa_mhi_debugfs_stats      ← 状态机与 dump
```

`ipa_mhi_connect_pipe` 就是**真正建立通道**的函数。`imp_handle_*` 在 kallsyms 里 0 命中
（静态符号），不能据此判断 NULL。

---

## 5. 「MHI」这个名字的真相

本机上 IPA 与 modem 的通道**不叫 `/sys/bus/mhi`**。它在 IPA 自己的客户端类型里：
`IPA_CLIENT_MHI_PRIME_TETH_PROD/CONS`、`IPA_CLIENT_MHI_PRIME_RMNET_PROD/CONS`，
跑在 **GSI** 硬件上，统计文件是 `mhip_gsi_stats`。vendor 源码里的
`DATA_IC_TYPE_MHI_PRIME_V01` 就是它。

---

## 5.5 驱动源码在哪（2026-12-24 找到）

`ipam.ko` 的上游源码以前没有，现在有了：

| 仓库 | 内容 | 用途 |
|---|---|---|
| `Dodge-CLO/android_kernel_oneplus_sm8750-modules` | **SM8750** 完整 `dataipa` 源码（`msm_ipa.h` 121 KB、`ipa_i.h` 117 KB、`ipa.c` 349 KB、`ipa_qmi_service.c` 94.6 KB、`ipa_mhi_proxy.c` 31 KB、`ipa_mpm.c` 100 KB），IPA 硬件 5.5 | **首选**。分支 `celerity-6.12` 是 6.12 移植，与机上 6.6.118 有 API 代差，引用前核对 |
| `dada-aosp/kernel_xiaomi_sm8750-modules` | 同一份 `dataipa`（分支 `clo-17`），含 `ipahal_fltrt.c` | 交叉验证 |
| `crdroidandroid/android_vendor_qcom_opensource_dataipa` | sm8650 版（分支 `15.0-caf-sm8650`），枚举与映射与上面相同 | 结构参照 |

有用的附带事实：

- `ipam.ko` 由 `ipa.c` + `ipahal` + `ipa_clients` 头文件构成；`ipanetm.ko` 只有 `ipa_net.c`，依赖 `ipam`。
- 驱动自己装下行规则的示例是 `ipa_flt.c` 的 `ipa3_install_dl_opt_wdi_dpath_flt_rules`，用的是
  `IPA_PASS_TO_ROUTING` + `rt_tbl_idx`。
- `__ipa_validate_flt_rule`（`ipa_flt.c:873`）对 `IPA_PASS_TO_EXCEPTION` 强制 `rt_tbl_idx == 0`。
- `ipa_debugfs.c` 的 `ip4_flt` 打印**软件表**（用户态原值）；`flt_v4_hw` 才是硬件回读。

`Linux-6.6.y-StrelitziaApus-Xiaomi-SM8750` 里**没有**下游 IPA，只有主线 `drivers/net/ipa`，对本问题无用。

## 6. 剩下的唯一线索与因果链

### 6.0 先排除：MHI proxy 这条路在这台机器上不用（2026-12-24 定案）

`ipa3_ctx->ipa_mhi_proxy` 全仓**只有一个赋值点**（`ipa.c:9363`，在 `ipa3_pre_init()` 里），来源：

```c
ipa_drv_res->ipa_mhi_proxy =
    of_property_read_bool(pdev->dev.of_node, "qcom,ipa-mhi-proxy");
```

**默认 `false`**（`ipa3_res = {0,}` + `kzalloc`，属性缺失即 false）。而这个开关是整条 MHI proxy 链的总闸：
`rmnet_ipa.c:5768` 里 `if (ipa3_ctx->ipa_mhi_proxy) imp_handle_modem_ready();` —— 关着，就没人调
`platform_driver_register` / `mhi_driver_register` / `imp_mhi_probe_cb` / `imp_mhi_trigger_ready_ind`，
也就不会有 `MHI_READY_IND`，modem 也不会发 `MHI_ALLOC_CHANNEL_REQ`。

**实测两边的 DTB 都没有这个属性**：

| 属性 | recovery `/proc/device-tree` | Android `/proc/device-tree` |
|---|---|---|
| `qcom,ipa-mhi-proxy` | 无 | **无** |
| `qcom,use-ipa-in-mhi-mode`（→ `ipa_config_is_mhi`） | 无 | **无** |
| `qcom,mhi-event-ring-id-limits` | 有 | 有（`[9, 11]`） |
| `qcom,ipa-hw-ver` | 有 | 有（`24`，与 debugfs `hw_type=24` 一致） |

**结论：不是「recovery 少了什么」，是这台手机本来就不走 MHI proxy。**
之前追的 `MHI_READY_IND` → `MHI_ALLOC_CHANNEL` → `mhi_prepare_for_transfer` 那条链**全部作废**，
不要再往上面投入。

下面这张 QMI 表仍然有效（它是普通 IPA QMI，与 proxy 无关），但标了 † 的两行在本机上不适用。

### 6.1 握手的每一步谁发起

**除第一步外，握手的每一步都是 modem 发起。**

| 消息 | 方向 | vendor 源码位置 |
|---|---|---|
| `INIT_MODEM_DRIVER_REQ` | AP → modem | `:499` / `:663` |
| `INIT_MODEM_DRIVER_CMPLT_REQ` | **modem → AP** | `server_handlers[]` `:1663`（注册了两次） |
| `INDICATION_REGISTER_REQ` | **modem → AP** | `:1633` |
| `CONFIG_REQ` | **modem → AP** | `:1654` |
| `MHI_ALLOC_CHANNEL_REQ` | **modem → AP** | `:1679` → `ipa3_handle_mhi_alloc_channel_req` `:301` |
| `MHI_CLK_VOTE_REQ` | **modem → AP** | `:1687` → `ipa3_handle_mhi_vote_req` `:334` |
| `MASTER_DRIVER_INIT_COMPLETE_IND` | AP → modem | `:1557`（需两个标志都为真） |
| `MHI_READY_IND` | AP → modem | `:2210`，本文件内**无调用点** |
| `MHI_PRIME_AGGR_INFO_REQ` | AP → modem | `:2034`，本文件内**无调用点** |

三个关键机制：

1. **可能致命的静默停顿**：处理 `MHI_ALLOC_CHANNEL_REQ` / `MHI_CLK_VOTE_REQ` 的两个函数通过
   函数指针转给 `ipa_mhi_proxy`；**指针为 NULL 时直接 return、不回任何响应**（`:314`、`:393`）。
   proxy 没初始化 → modem 的「给我分配通道」请求石沉大海。

2. **`MHI_READY_IND` 依赖 `client_sq`，而它在无 WLAN 的场景下只能来自 modem**：
   `ipa3_qmi_send_mhi_ready_indication` 发给 `&ipa3_qmi_ctx->client_sq`。`client_sq` 在 SM8750 源码里
   有 **6 处写入点**——`ipa3_handle_indication_req`，以及 5 处都在 **WLAN 数据通道 handler**
   （`add_filter` / `remove_filter` / `wlan_ctrl_pkt_rcvd` / `add_ctrl_filter` / `remove_ctrl_filter`）。
   所以「必须先收到 modem 的 `INDICATION_REGISTER_REQ`」在**没有 WLAN 流量的 recovery 里**成立，
   但不是绝对的。代码没有为它做兜底（对比 `MASTER_DRIVER_INIT_COMPLETE_IND` 两种先后顺序都有处理）。

   > 更正：早前从一份 67 KB 的旧版 `ipa_qmi_service.c` 得出的「`client_sq` 唯一写入点」不成立。

3. **AP 侧的 QMI server 已经注册成功**（用控制流排除法证明：`:663`/`:678` 能打印 ⇒ 唯一调用点
   执行过 ⇒ `ipa_q6_clnt` 非空 ⇒ 没走失败 goto ⇒ `qmi_add_server(0x31, 1, 1)` 成功）。
   所以「server 没注册」已排除。

### 一个想错了的方向（已更正）

~~在 Skyward 里实现 QMI server 来收 modem 的请求~~——**错的**。recovery 里注册 A5 server 的是
vendor 驱动 `ipam` 自己，modem 的请求投给它；Skyward 再注册只会冲突。
Skyward 能做的是**通过 `/dev/ipa` ioctl 触发驱动**，而不是接管协议。
（顺带确认：Skyward 的 QMI 是纯 client，modem 主动发来的请求在 `qmi.rs:337-340` 被丢弃；
`ipa.rs` 只有 6 个 ioctl，全是规则/路由/端点映射，无通道建立类。）

---

## 7. 下一阶段的作战顺序

方向已纠正：MHI proxy 链排除（§6.0）后，问题回到**普通 WAN 通路**——modem 的包经 GSI pipe 进 IPA、
再由 `rmnet_ipa0` 收上来。

1. **读源码弄清「已连接端点」是在哪一步产生的**（首选，纯源码，不用动设备）：
   `Dodge-CLO/android_kernel_oneplus_sm8750-modules` 的 `celerity-6.12` 分支，
   `ipa_v3/ipa.c` 里的 `ipa3_wwan_ioctl`、`ipa3_setup_wan_prod_pipe`、`ipa3_setup_wan_cons_pipe`。
   已知 `soc:qcom,rmnet-ipa → rmnet_ipa3` 在 recovery 里**是绑定的**，`ipa3_wwan_ioctl` 也打出了
   `dev(rmnet_skyward) register to IPA`——所以断点在更后面。
2. **改 `ipam.ko`**，把被静默吞掉的 QMI result 打出来：`ipa3_check_qmi_response()`
   （SM8750 的 `ipa_qmi_service.c:516-546`）在 `rc >= 0` 且 result 非零时静默返回 0。
   代价是重建 vendor 内核模块（本机有 `build_ko_6118*.sh` 一类现成脚本）。
3. 兜底：`is_ssr_bootup`（来自 `ipa3_uc_loaded_check()`）在 recovery 下的真实值。

**已经不用再做的**：读 MPM 节点（与 Android 完全一致）、追 MHI proxy 链（本机不用）、
抬高 IPA 日志级别（没有开关）、在 Skyward 里实现 QMI server（server 属于 `ipam`）、
调过滤规则动作码（0 是对的）。

---

## 8. 红线

- **禁读** `/sys/kernel/debug/ipa/{ip4_rt, ip4_rt_hw, ip6_rt_hw}` —— 读一次内核崩机。
  `ip4_rt` 已从代码的 `TABLES` 常量里删除。`ip4_flt` / `ip6_flt` 安全（读一次把表写进内核日志）。
- **禁 `dmesg -c`**（清空环形缓冲区 = 销毁证据）。
- **禁直写 `/dev/block/by-name/*`**（连 `dd if=` 纯读也会被拦）。
- **调试产物落 `/data/local/tmp/skyward-debug/`**，不落 `/tmp`（tmpfs，复位即丢）。
- **另一台设备 `7395f737`（MIX 4）绝不要碰**；所有命令显式带 `-s 22ddc3a6`。
- 每次进 recovery 后、**执行任何操作之前**，先用 `question` 推选项等用户确认 `/data` 解密。

---

## 9. 原始证据索引（`raw/`）

| 文件 | 内容 |
|---|---|
| `mhi-probe.txt`、`mhi-probe2.txt`、`android-mhi-sample.txt` | MHI 排查：recovery 干净态 vs Android 正常态 |
| `android-dmesg-full.txt` | Android 完整 dmesg（缓冲区已回卷，从 uptime 4455 起） |
| `android-ipa-live.txt`、`android-addr-*.txt`、`android-route-qrtr.txt` | Android 的地址、路由、IPA 计数 |
| `android-flt-table.txt` | **Android 的过滤表原件**（`act:3` 参照） |
| `android-ipa-knobs.txt`、`android-ipa-mhi-proxy.txt`、`android-ipa-mhi-state.txt` | 日志开关排查、`ipa_mhi_proxy` 符号、MPM ring 参照值 |
| `android-sar-probe*.txt`、`qsap-*` | SAR / Smart Transmit 排查 |
| `tlv2-*`、`tlv-run.log` | 原始 TLV dump 那一轮（地址问题结案） |
| `flt12-*` | `FLT_EP=12`（pipe 6）那一轮 |
| `act3-*` | `act=3` 修正验证那一轮 |
| `sar-run.log`、`pm*.log`、`mpm-run.log`、`run*.log`、`ipa-watch*.txt` | 各轮运行日志 |
| `dmesg-live11.txt`、`oops-report.txt`、`pmic-report.txt` | 第 11 轮实时落盘、oops 分区、PMIC PON |

**已知最硬的一条现场记录**：`act3-dmesg-live.txt` 抓到了 modem 的崩溃原因
`rtsar_framework.c:3546:Smart Transmit License Check Failure Code (1, 1, 1)`——
前十一轮全部错过，因为日志没有持续落盘。方法见仓库 `docs/debug-logging.md`。

---

## 10. 第 16 轮（2026-12-25）：过滤器端点纠正 + 地址字节序修复确认

镜像 `out/skyward-xuanyuan-flt-20261225.img`，sha256 `ecc3abf4aa2029ba254073ef857229203989c86e9a1115170d021a76f2b032ec`。
`run.conf`：`NAME=probe2 MAXTRY=3 SUB=2 FLTEP= QSAP=0`（`FLTEP` 留空，让 probe 自己找）。

### 10.1 小端修复确认（实测，结案）

QMI `WDS GetRuntimeSettings` 的 IPv4 字段按小端读之后，地址与 DNS 都落在运营商真实值上：

| 轮次 | `0x1e` 原始字节 | 小端读出 | DNS |
|---|---|---|---|
| `le` | `90 53 43 0a` | `10.67.83.144` | `202.102.213.68` `61.132.163.68`（江苏电信） |
| `probe2` | — | `10.16.32.126` | 同上 |

掩码 `/32`、网关同址、MTU 1500，都合理。**这条不再是问题**，不要再回到"地址解析"上找原因。

### 10.2 client→pipe 全表（实测，本轮 probe 打出）

```
[19113.331173] skyward: cellular: ipa-flt: clients that hold a pipe (client:pipe):
12:6 13:28 18:1 19:30 27:25 32:9 33:17 34:2 35:24 36:14 51:18 52:12 53:22 54:13 62:4 63:32
```

按 `msm_ipa.h` 的 `enum ipa_client_type` 对号，蜂窝这条路的端点归属就确定了：

| client | 名字 | IPA 端点 | 角色 |
|---|---|---|---|
| 34 | `APPS_WAN_PROD` | 2 | 上行生产者（AP → IPA） |
| 35 | `APPS_WAN_CONS` | 24 | 下行消费者（IPA → AP） |
| 52 | `Q6_WAN_PROD` | 12 | **下行入口**（modem → IPA） |
| 53 | `Q6_WAN_CONS` | 22 | 上行出口（IPA → modem） |

与 `rmnet_ipa0 reports endpoint 1 on pipes 2/24`（prod 2 / cons 24）互相印证。

### 10.3 三条被推翻的结论（不要再走）

1. **`DOWNLINK_PIPE = 10` 不存在。** 没有任何 client 持有端点 10；本轮 probe 直接证明了这一点。
   代码里那段"找持有端点 10 的 client"的探测因此永远落空，只能走回退分支。
   → 正确做法是直接用 `Q6_WAN_PROD`(52)，不必再猜。
2. **"规则没进硬件"是我们自己的误报。** 本轮 `ipa-flt` 报 `rules in HW = 0 … 没涨`，
   但同一份 dmesg 里驱动打印的过滤表 dump 明确有这一条：
   ```
   ep_idx:12 rule_idx:0 act:0 rt_tbl_idx:12
   attrib_mask:00000000 retain_hdr:0 eq:0
   hashable:0 rule_id:1 max_prio:0 prio:1
   ```
   规则确实进了端点 12 的表、动作 0（走路由表）、指向 `ipa_dflt_wan_rt`。
   → `ipa.rs` 里那个"计数没涨 = 没进硬件"的判据**不可用**，别拿它下结论。
3. **把下行交给 client 53 的自建路由规则是错的。** 53 是 `Q6_WAN_CONS`，即 modem 的上行消费者；
   一条 `at_rear=0` 的 catch-all 指向它，会盖掉内核自己那条（指向 35、带 qmap 头），把下行送回 modem。
   → 默认已停用（`SKYWARD_IPA_RT_DST` 不设即不自建规则），让内核建的 `ipa_dflt_wan_rt` 原样生效。

### 10.4 本轮仍未解决的（下行依然 0）

`4 packets transmitted, 0 received`、`rx_packets delta = 0`。本轮 dmesg 里 **`IPAERR` 0 条**，
所以不是某一步配置失败。已知非致命的 init 噪声（每轮都有，别追）：

```
ipa ipa_pc_qmp_enable:12270 mailbox channel request failed, ret=-2
ipa ipa3_uc_send_cmd_64b_param:1089 uC cmd(17): Received status 4, Expected status 0
ipa ipa3_deferred_holb_work:389 Failed to enable HOLB monitoring -14
ipa ipa3_setup_apps_low_lat_prod_pipe:376 Configuring low lat prod without rmnet config
```

现在的状态是：过滤器在正确的端点（12）上、指向正确的路由表（`ipa_dflt_wan_rt` → 35 + qmap 头）、
上行通、下行 0、modem 自数收发双向都是 0。这与 §1 的判断一致——**问题在 modem 侧，不在规则侧**。

### 10.5 复位取证（本轮顺带查清）

`dial` 结束后约 88 s 的整机复位**不是** hang_detect、**不是** modem SSR、**不是**主动 reboot：
那次复位在 oops 分区（mtdoops，`dump_oops=1` + `printk.always_kmsg_dump=1`）**一条记录都没留**，
下一个空槽整片 `0xFF`，pstore 也空；而同一台机器上 Android 的干净 reboot 和 recovery 的
`reboot,shell` **都留了** `reason = 5`。→ **内核没参与关机的硬件级复位（看门狗/PMIC）**。
`vendor.minidump.crash_reason=kpanic` 指向"panic 落盘没完成被看门狗收走"，**这条是推断**。
完整取证：`docs/reboot-forensics.md`（原始 dump 不在仓库，采集方法见那份文件 §5）。

配套改动：`dial-pmstats.sh` 收尾时不再只剩一份快照，会留一个**脱离脚本的后台 dmesg 抄写器**
（每 5 s 把最后 200 行追加到 `logs/<run>/kmsg-after-dial.txt`，最多 20 分钟），
这样复位前那几十秒的内核日志不会再丢。

## 11. 第 17 轮（2026-12-25）：GRO_HW 真正打开，并由此暴露出两处真 bug

### 11.1 结案：`rx-checksumming` 这个名字是错的

内核 `net/ethtool/common.c:57` 里 `NETIF_F_RXCSUM_BIT` 的字符串是 **`rx-checksum`**，
不是 `rx-checksumming`（后者是 userspace `ethtool` 打印用的名字，内核表里没有）。
上一轮的改动用错了名字，所以 `GSTRINGS` 查不到它，整条 GRO_HW 使能直接放弃。
改对之后本轮实测：

```
rx-gro-hw is bit 55 and rx-checksum bit 40; asked for 0x800000, held 0x800000 of 0x800000 offered
```

`held` 终于是 `0x800000`——**GRO_HW 真正生效了**。这条路走对了。

### 11.2 但打开 GRO_HW 会换掉下行的 ingress pipe（本轮最大发现）

驱动 `rmnet_ipa.c:1797-1804`（legacy 路径）：

```c
ipa_wan_ep_cfg->client = IPA_CLIENT_APPS_WAN_CONS;        // 35
ingress_eps_mask |= IPA_AP_INGRESS_EP_DEFAULT;
if (dev->features & NETIF_F_GRO_HW) {
    ipa_wan_ep_cfg->client = IPA_CLIENT_APPS_WAN_COAL_CONS;  // 95
    ingress_eps_mask |= IPA_AP_INGRESS_EP_COALS;
}
```

**它是覆盖而不是并存**：GRO_HW 一开，`APPS_WAN_CONS`（client 35 → pipe 24）的 pipe
**根本不建**，只建 `APPS_WAN_COAL_CONS`（client 95 → pipe 23）。实测对比：

| 轮次 | GRO_HW | `pm_stats` 里 Client[8] | pipe |
|---|---|---|---|
| grohw4 | 未生效（`held 0`） | `IPA_CLIENT_APPS_WAN_CONS` | 24 |
| grohw5 | 生效（`held 0x800000`） | `IPA_CLIENT_APPS_WAN_COAL_CONS` | **23** |

这正好解释了为什么 Android 上有 pipe 23 而我们之前从来没有——Android 的 GRO_HW 是开着的。

### 11.3 由此产生的两处真 bug（本轮已修）

**Bug C：内核自建的 rt 规则指向一条不存在的 pipe。**
`ipa3_setup_dflt_wan_rt_tables()`（`rmnet_ipa.c:486-495`）把 `dst` 写死成
`IPA_CLIENT_APPS_WAN_CONS`（35 → pipe 24）。GRO_HW 一开，那条 pipe 不存在，
内核自己的规则就全部指向空。→ 我们必须在表头插一条自己的 catch-all，`dst` 指向
**驱动实际建的那一条**。判据不能靠 `pipe_of`（它答的是静态映射，两个 client 都给 pipe），
只能用 `pm_stats` 里驱动列出的那个 client 名。

**Bug D：我们的 rt 规则 `hdr_hdl = 0`，等于不插 QMAP 头。**
内核的规则带的是 `ipa_qmap_hdr` 的 handle。我们的规则填 0，就是告诉 IPA「这条规则不插头」，
而 AP 侧 rmnet 会拿收到的前几个字节当 QMAP 头解析——**必然失败**。
修法：用 `IPA_IOC_GET_HDR`（`_IOWR(0xcf, 19, ...)`）按名字查回 handle，
填进规则，用完 `IPA_IOC_PUT_HDR`（`_IOW(0xcf, 20, uint32_t)`）归还引用计数。

> 内核那个头是用 `ipa_add_hdr()` 加的普通条目（只是放在 DDR 表，`status=IPA_HDR_TO_DDR_PATTERN`），
> 名字实测是 **`ipa_qmap_hdr`**（Android dmesg 里 `name:ipa_qmap_hdr len=8`）。
> `GET_HDR` 没有"只允许动态头"的过滤，按名能查到。注意 debugfs 的 `/ipa/hdr` **不打印 handle**，
> 且全程 `pr_err()`，`cat` 读不到东西——查 handle 只能走 `GET_HDR`。

### 11.4 一处认知修正：`hw_tx` / `tx_compl` 不能证明包到了 modem

这两个计数器只证明**包离开了 AP 的 ring**（descriptor 写进 GSI / IPA 回 `WRITE_DONE`），
不代表 Q6 取走了。所以 `hw_tx=11, tx_compl=11` 与 modem 侧 `bearer-stats: tx_packets 0`
**并不矛盾**，两者自洽于"包在 IPA 内部被丢掉"。

配套的另一条：上行（TX）走 `ipa_tx_dp(IPA_CLIENT_APPS_WAN_PROD)`，管道是 `IPA_BASIC` 模式，
**必须过 filter/routing**。PROD pipe 建立时只装一条粘性默认规则 `PASS_TO_EXCEPTION`；
真正把上行送去 modem 的 `PASS_TO_ROUTING` 规则来自 **modem 通过 QMI 下发的 UL filter 规则**
（`num_q6_rules`），且必须在 `ADD_MUX_CHANNEL` 或 `handle3_egress_format` 之前到达，
否则那两处只打印 `haven't registered to IPA` / `no UL-rules` 并且**永不重试**。
这是下一轮首要排查的假设。

### 11.5 本轮交付

- `crates/skyward-net/src/rmnet.rs`：`RX_CHECKSUM = "rx-checksum"`（名字修正 + 注释说明两者区别）。
- `crates/skyward-net/src/ipa.rs`：
  - 新增 `APPS_WAN_COAL_CONS = 95`、`PM_STATS`、`QMAP_HDR = "ipa_qmap_hdr"`。
  - 新增 `Ipa::hdr()` / `Ipa::put_hdr()` 与 `GetHdr` 结构（含偏移断言测试）。
  - `add_rt()` 增加 `hdr` 参数；`route_to()` / `add_catch_all()` 按 `pm_stats` 判据决定 `dst`，
    并带上 QMAP 头；头查不到时**仍发规则但明说**（不静默放弃）。
  - 新增测试：`the_ingress_client_is_the_one_the_driver_list_names`、
    `a_header_is_looked_up_by_a_name_the_kernel_keeps`、`a_name_that_does_not_fit_is_refused`，
    并把两个新 ioctl 号并入 `a_request_number_is_the_one_the_header_folds`。
- 107 个测试通过，`cargo check` 零警告，`BUILD_EXIT=0`，`out/verify.sh` → `ALLDONE`。

### 11.6 下一步（按顺序）

1. **刷本轮镜像实测**：看 dmesg 是否出现 `rx-gro-hw ... held 0x800000`、
   `the driver built the downlink's pipe for client 95 (APPS_WAN_COAL_CONS)`、
   `with header <非零>`；再看 `wan_rx` 是否动。
2. **若下行仍 0，转查上行**：按 §11.4 的假设，读 `ip4_flt` 的 dump（注意它 `pr_err`，
   只能从 dmesg 看）确认 `ep_idx:2` 上有没有 `act:0` 的规则。
   只有 `act:3`（`PASS_TO_EXCEPTION`）就说明 modem 的 UL 规则从没装上。
3. **若需要同时建两条 ingress pipe**：legacy ioctl 做不到（§11.2 是覆盖语义），
   得改发 v2 ingress ioctl（`RMNET_IOCTL_EXTENDED_V2` + `SET_INGRESS_DATA_FORMAT_V2`，
   一次传 COALS、DEFAULT 两条，顺序必须先 COALS）。
   坑：`wan_rt_table_setup` 已置位时返回 `-EPERM`（第二次必踩）；
   DEFAULT 建在 COALS 之前会触发 mutex 双重解锁。**这条路留作备选，先试 1、2。**

