# R2 验证缓存、失效与运行期刷新

## 三种独立状态

| 状态 | 权威 | 生命周期 |
| --- | --- | --- |
| Discovery snapshot | `Browser.discovery`（进程内 Mutex<Option<DiscoveryReport>>） | turn compose/设置打开/重扫/resolve 失败刷新一次覆盖；不轮询、不常驻进程 |
| Verification fact | `VerificationStore`（进程内内存，按 fingerprint 缓存成功/部分结果） | 指纹变化/卸载/重扫失效；不写数据库、不跨重启持久化 |
| Live Browser Session | `Browser.live`（backend + tabs/active/generation + 协商能力） | 启动/显式切换/shutdown；刷新/配置热更新/默认失败不触碰 |

## 缓存与单飞

- 成功/部分 Fact 按 `fingerprint` 复用：首次真实使用（`ensure_live`）命中缓存时不重复探测。显式“测试连接”/`leveler browser test` 是用户主动重测，按需执行新的隔离验证（`D06`）；并发同时到达的重复测试通过单飞锁复用同一结果（`D08`）；失败不阻塞后续重试（`D07`）。
- `VerificationStore` 每 fingerprint 一个异步锁串行化并发验证；后到并发调用者在锁后复用已完成的成功/失败（按 completion sequence 与调用进入序号判断，只有真正并发完成的失败才复用，后续新调用重试）。
- 一个调用取消释放锁并由等待者自行验证，不错误终止其他请求；取消清理进程组与临时 Profile。
- `attempts` 每候选递增：旧 attempt 的迟到结果被 `record_if_current` 丢弃，不覆盖新验证结果（`D10`）；Desktop 事件按 `test_id` 忽略过期响应。
- 首次真实使用：`ensure_live` 在 Live Backend 上探测并记录 `via_live_session=true`，不先启动探测再启动正式浏览器；缓存命中时直接使用缓存能力事实，仍只需真实启动一次。

## 失效与刷新

- 每次 `refresh_discovery` 重新计算候选与指纹，`retain_current`：
  - 指纹相同→保留；
  - 指纹变化→记录 `Unverified(reason="browser program changed since verification")` 并清除旧指纹成功缓存；
  - 候选消失→移除状态。
- 使用前 `resolve_current_target` 重新读取文件元数据（System 模式重读平台签名；确定性输入用注入签名）并对比发现指纹；变更时刷新发现并重新解析一次；仍不一致返回 `BrowserError::IdentityChanged`，不继承旧验证结果。
- 真实测试：修改可执行文件后 `verification_state` 变为 Unverified，重新验证得到新指纹失败/成功；Live Session 在刷新后保持原 product/candidate/tabs。
- 发现刷新不启动任何浏览器进程；不新建后台 watcher/轮询服务；PATH 由冻结 EnvSnapshot 提供，运行中向冻结 PATH 增加目录的限制继续披露。

## 实测

- 真实 Brave：显式重测产生新 VerificationFact 且进程清理；同一句柄首次真实使用复用 test connection 缓存（`via_live_session` 保持 false，无额外探测）；新句柄首次使用在 Live Backend 探测（`via_live_session=true`，无第二次启动）。
- `tests/r2_selection.rs`：失败分类/身份变化失效/取消清理/临时 Profile 清理/热配置。
- `verify.rs` 单元测试：缓存复用、指纹变化不复用、并发失败合并、刷新清理、迟到 attempt 不覆盖。
