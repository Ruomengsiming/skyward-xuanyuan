# 交接 — 2026-12-25 蜂窝下行会话

本文件只覆盖 **2026-12-25 这一天的会话**。更早的历史在 `handoff-xuanyuan-cellular.md` 与
`cellular-downlink-results.md`，那份文档仍然有效，但其中的部分判断已被本文件 §4 推翻。

## 1. 一句话现状

下行仍然不通，但**方向换了**：不再是下行路由选错，而是**上行包在 IPA 内部被丢掉**——
modem 自己的计数器 `tx_packets 0` 就是它从没收到过任何包。本轮已把这条链上的两处真 bug 修好并
在设备上验证生效，第三处（上行过滤规则）已定位到具体代码行、修复已写进代码但**尚未在设备上验证**。

## 2. 本轮已提交并验证生效的修正

镜像 `5f7216bf…`（grohw6 轮）实测 dmesg：

```
rx-gro-hw is bit 55 and rx-checksum bit 40; asked for 0x800000, held 0x800000 of 0x800000 offered
ipa-flt: the driver built the downlink's pipe for client 95 (APPS_WAN_COAL_CONS) ...
         the v4 routing rule is handle 13, handing everything to client 95 with header 5
```

三件事都真的生效了：

1. **`rx-checksum` 这个名字**（`crates/skyward-net/src/rmnet.rs`）。内核
   `net/ethtool/common.c:57` 里 `NETIF_F_RXCSUM_BIT` 的字符串是 `rx-checksum`，不是
   `rx-checksumming`（后者是 userspace `ethtool` 打印用的名字）。名字错 → `GSTRINGS` 查不到
   → 整条 GRO_HW 使能放弃。改对后 `held 0x800000`，第一次真正生效。
2. **打开 GRO_HW 会换掉下行 ingress client**（`rmnet_ipa.c:1797-1804`）。它是**覆盖**语义：
   GRO_HW 一开，驱动把 client 从 `APPS_WAN_CONS`(35 → pipe 24) 换成
   `APPS_WAN_COAL_CONS`(95 → pipe 23)，**pipe 24 根本不建**。内核自建的 `ipa_dflt_wan_rt`
   规则写死指向 client 35，于是全部指向一条不存在的 pipe。判据用 `pm_stats` 里驱动列出的
   client 名（`pipe_of` 答的是静态映射，两个 client 都给 pipe，不能用来区分）。
3. **rt 规则必须带 QMAP 头的 handle**（`crates/skyward-net/src/ipa.rs`）。原来的
   `hdr_hdl = 0` 等于告诉 IPA「这条规则不插头」，而 AP 侧 rmnet 会拿收到的前几个字节当 QMAP
   头解析——必然失败。现在按名字 `ipa_qmap_hdr` 用 `IPA_IOC_GET_HDR` 查回 handle 填进去，
   用完 `IPA_IOC_PUT_HDR` 归还引用计数。

## 3. 本轮定位到、已改代码、**尚未验证**的第三处

### 3.1 结论

**装上行过滤规则的唯一代码路径，被一个「规则还没到」的竞态跳过了，而且永不重试。**

- 唯一入口：`rmnet_ipa.c:1978`，在 `handle3_egress_format()`（v1 egress ioctl）里。
- 门控：`rmnet_ipa.c:1973` 的 `if (rmnet_ipa3_ctx->num_q6_rules != 0)`。规则没到就只打一行
  `no UL-rules`（`IPAWANDBG`，默认看不见），**没有任何重试**。
- 另一个门控：`rmnet_ipa.c:1975` 的 `!ipa3_qmi_ctx->modem_cfg_emb_pipe_flt`（DT 属性
  `qcom,modem-cfg-emb-pipe-flt`）。若为真则整段跳过，等多久都没用。

### 3.2 证据（同一轮 dmesg，grohw6）

```
205.193026  request 6 answered 0x1e    ← egress format，我们发的
205.243564  request 7 answered 0x1e
205.243648  ipa-wan ipa3_wwan_ioctl:2919 dev(rmnet_skyward) register to IPA
```

`register to IPA` 这行是 `IPAWANERR_RL`，**只在 `num_q6_rules != 0` 时打印**
（`rmnet_ipa.c:2917-2921`）。所以 205.243 时规则已在，而我们发 egress 是 205.193——**早了 50 ms**。

另一条硬证据：Android 的 `ip4_flt_hw` 里有 **14 条 `ep_idx:2` 上行规则**；
我们 recovery 的过滤表 dump 里**只有 `ep_idx:12`**（我们自己的下行规则），`ep_idx:2` 一条都没有。

### 3.3 已改的代码（未验证）

`crates/skyward/src/cellular.rs` 的 `programme()`：

- 把 `IPA_AGGREGATION`（egress format）从**第一个**挪到**最后一个**发，排在
  `IPA_FORMATS`(ingress) 和 `IPA_REGISTER`(mux) 之后。
- 在 register 之前取日志偏移 `rmnet::log_mark()`，register 之后用
  `rmnet::log_says_since(mark, "register to IPA")` 判断驱动**本轮**是否已持有规则
  （只认本轮新增日志，避免被上一轮的同名行误导）。
- register 之后加一个 `settle_for_uplink_rules()`（500 ms 有界等待），然后才发 egress。
- 日志会明确打印驱动本轮是否持有规则，以及 egress 是在什么状态下发出的。

`crates/skyward-net/src/rmnet.rs` 新增三个函数：`log_mark()` / `log_says_since()` /
`read_log()`（用 `klogctl` 读、不消费），常量 `UPLINK_RULES_SAID`。

### 3.4 交付物

- 镜像 `70ee9503…`，`BUILD_EXIT=0` + `out/verify.sh` → `ALLDONE`，已放到
  `E:\MiMoProject\Xiaomi15Ultra\skyward-xuanyuan-OS4.0.5.0.XOACNXM.img`。
- `cargo test -p skyward-net` → 107 passed，`cargo check` 零警告。

## 4. 被本轮推翻的旧结论（别再走）

| 旧结论 | 现在的判断 |
|---|---|
| `hw_tx` / `tx_compl` 上涨 = 包到了 modem | **错**。只证明包离开了 AP 的 ring（descriptor 写进 GSI / IPA 回 `WRITE_DONE`）。与 modem 侧 `tx_packets 0` 完全自洽 |
| `ipa3_wwan_register_to_ipa()` 返回 0 = 规则已进硬件 | **错**。它只调 `ipa3_register_intf_ext()`（`ipa_intf.c:74-157`），后者仅 `list_add_tail` 挂进软件链表，**一条规则都没提交** |
| `endpoint: pipes 2/24` 可作为下行 pipe 依据 | **不够**。`GET_EP_PAIR` 用的是 `ipa_get_ep_mapping(APPS_WAN_CONS)` 静态映射，恒为 24，不反映 GRO_HW 后实际建的 pipe 23 |
| 下行 0 是下行路由选错 | **不完整**。路由确实错了（已修），但根因在上行：modem 收不到包，自然不会回包 |

## 5. 下一步（按顺序，都在设备上）

1. **刷 `70ee9503` 验证 §3 的修复**。看 dmesg 是否出现：
   - `uplink rules: the driver held the modem's filter rules ...`
   - `request 6 answered ...` 出现在 `request 5` 之后
   - 最关键：`ip4_flt` 的 dump 里出现 `ep_idx:2`（该文件是 `pr_err` 输出，
     **`cat` 读不到，只能从 dmesg 看**）
2. 若 `ep_idx:2` 出现但下行仍 0，看 `wan_rx` 与 modem 的 `bearer-stats`：
   - `bearer-stats` 的 `tx_packets` 若开始涨，说明上行通了，问题回到下行链路
   - `bearer-stats` 仍为 0，说明上行还有别的问题
3. 若日志说驱动**本轮没有**持有规则（`did not hold`），说明 500 ms 不够或规则根本没来。
   这时把 `UPLINK_RULES_SETTLE_MS` 调大，或改成轮询到出现为止（上限放宽）。
4. 若确认规则**永远不会来**，查 DT 属性 `qcom,modem-cfg-emb-pipe-flt`：
   为真时驱动整段跳过，此时要么改 DT，要么走 v2 ioctl 路径。

## 6. 红线（不变）

- 设备操作只走 `android-debug-mcp_*`，所有命令显式带 `-s 22ddc3a6`；
  另一台设备 `7395f737`（MIX 4）**绝不要碰**。
- **禁读** `/sys/kernel/debug/ipa/{ip4_rt, ip4_rt_hw, ip6_rt_hw}`（读一次内核崩机）；
  `ip4_flt` / `ip6_flt` 安全。
- 禁 `dmesg -c`；禁直写 `/dev/block/by-name/*`。
- 调试产物落 `/data/local/tmp/skyward-debug/`，不落 `/tmp`。
- **每次进 recovery 后、执行任何操作前，先用 `question` 工具确认 `/data` 已解密。**
- 刷机流程：先备份两槽（`fastboot_backup_partition recovery_a` / `recovery_b`，必须在进
  bootloader **之前**做）→ `device_reboot` bootloader → `fastboot_flash`（`slots=a`、`slots=b`
  各一次，带 `backupPath`+`backupSha256`+`confirmToken`）→ `fastboot_reboot` recovery。
- 每次调试结束把设备切回 Android 态。

## 7. 本轮已知的非致命噪声（别追）

```
ipa_pc_qmp_enable:12270 mailbox channel request failed, ret=-2
ipa3_uc_send_cmd_64b_param:1089 uC cmd(17): Received status 4
ipa3_deferred_holb_work:389 Failed to enable HOLB monitoring -14
ipa3_setup_apps_low_lat_prod_pipe:376 Configuring low lat prod without rmnet config
gsi_stop_channel chan=N busy try again
ep not connected ep_idx=N
```

`mhip_gsi_stats` 全 0 是**预期值**：`ipa_mhi_proxy` 只服务 APQ/PCIe 外挂 modem，
SM8750 走 embedded，`qcom,ipa-mhi-proxy` 在 recovery 和 Android 的 DTB 里都没有。

## 8. 原始证据位置

本轮（grohw6）的原始日志在 `E:\MiMoProject\Xiaomi15Ultra\diag_ipa_recovery_20261224\raw\`：

| 文件 | 内容 |
|---|---|
| `grohw6_dmesg-live.txt` | 本轮内核日志，§3.2 的时序证据出自此 |
| `grohw6_run.log` | 脚本输出，含 ping 结果与计数器 delta |
| `grohw6_s3_stats.txt` / `grohw6_s3_pm_stats.txt` | IPA 计数器与 client 列表（含 GRO_HW 后 client 95） |
| `grohw6_ipa-watch.txt` | client 表随时间的变化 |

Android 参照值在 `E:\MiMoProject\Xiaomi15Ultra\diag_ipa_android\`，
其中 `ipa_ip4_flt_hw_android.txt` 是 §3.2 那条「Android 有 14 条 ep_idx:2」的来源。
