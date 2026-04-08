# Wallet Guardian

> 主题：为区块链构建 AI Agent 金融基础设施（Solana / Anchor）  
> 项目类型：Solana 智能合约（链上风控金库）+ TypeScript 测试（Anchor Mocha）  

---

## 1. 项目背景与意义

### 1.1 为什么需要“AI Agent 金融基础设施”？

随着大模型与工具链的发展，**AI Agent** 不再只是聊天机器人，而是可以代表用户执行一系列复杂动作的“数字员工/数字分身”，包括：

- 订阅和支付 SaaS
- 自动化交易与再平衡
- 支付算力/数据/API 的费用
- 在链上参与 DeFi 或 NFT 市场
- 与其他 Agent 进行按规则协作（例如：完成任务即付款）

但只要牵涉到“花钱”，就会立刻遇到一个核心问题：

> **如何在不牺牲自动化的前提下，保证资金安全、可控、可追责？**

如果你把私钥完全交给 Agent——它一旦被提示注入（Prompt Injection）、被恶意工具误导、或被供应链攻击（依赖库/插件被植入后门），损失将无法挽回。

因此需要一套**链上可验证的资金控制层**：

- 资金放在链上金库中（而不是散落在 Agent 钱包）
- 支出必须遵守明确策略（限额、白名单、冻结等）
- 关键动作需要第二签/风控守护（Guardian）
- 每笔资金流动可审计（事件日志、可重放回溯）

本项目就是在 Solana 上实现一个 **“Agent 金库 + 风控策略 + 双签守护 + 可回收 rent 的提款单工作流”** 的最小可用版本（MVP）。

### 1.2 本项目要解决什么问题？

我们实现了一个链上“金库”（Vault），你可以把它理解成：

- 一个“保险箱”（存钱）
- 一套“自动门禁规则”（策略）
- 一个“双人开锁机制”（Owner + Guardian）

Agent 或脚本可以自动发起提款请求，但必须满足：

- 在可用限额内
- 收款方可选必须在白名单
- Vault 未被冻结
- Guardian 已审批

这样可以做到：

- **自动化**：允许 Agent 发起与执行流程
- **可控**：链上强制限额、白名单、冻结
- **可恢复**：可通过冻结阻断风险、通过 guardian 阻止未授权支出
- **可审计**：链上事件记录了关键动作

---

## 2. 你将学到的 Solana / Anchor 概念（零基础版）

本节尽量用“生活类比”帮助没有开发经验的同学理解。

### 2.1 Solana 是什么？

可以把 Solana 理解为一台“全球共享的状态机”（一台超级公开的电脑）：

- 它保存了所有账户的余额与数据
- 任何人都可以提交交易，让这台机器按程序执行
- 程序一旦部署，任何人都可以调用

### 2.2 账户（Account）是什么？

Solana 的一切都是“账户”。

> 参考：Solana 官方文档《核心概念 / 账户》：https://solana.com/zh/docs/core/accounts

在 Solana 的定义中，账户是一个以 **32 字节地址**为键的键值存储记录。每个账户包含 5 个字段：

- `lamports`：账户余额（Solana 的最小单位；1 SOL = 1,000,000,000 lamports）
- `data`：任意字节数据（用于存储程序状态）
- `owner`：拥有该账户的程序 ID（决定谁能写该账户的 `data`）
- `executable`：是否为可执行程序（true 表示该账户是程序）
- `rent_epoch`：与租金（rent）机制相关的字段

补充要点：

- **账户地址不同于“用户名”**：地址是公钥（或 PDA），用来唯一标识账户。
- **写账户数据需要权限**：程序只能写 `owner` 等于自己 program id 的账户数据（或由 runtime 允许的系统账户特定字段）。

### 2.3 程序（Program）是什么？

> 参考：Solana 官方文档《核心概念 / 程序》：https://solana.com/zh/docs/core/programs

Solana 的“智能合约”称为 Program。官方描述的关键点是：

- Program 会被编译成 **sBPF** 在链上执行
- **程序本身是无状态的（stateless）**
- 所有可变状态都存储在**独立的数据账户**里，程序通过指令传入这些账户来读写

这也是我们为什么要用 `Vault` 账户保存策略、统计等状态。

### 2.4 指令（Instruction）是什么？

> 参考：Solana 官方文档《核心概念 / 指令》：https://solana.com/zh/docs/core/instructions

指令是一次“请求程序执行”的描述，核心组成包括：

- `programId`：要执行哪个 program
- `accounts`：本次执行会读写哪些账户（以及它们的权限：是否可写、是否为 signer）
- `data`：不透明字节数组（程序自行解释；Anchor 中通常是序列化后的方法编号 + 参数）

### 2.5 交易（Transaction）是什么？

> 参考：Solana 官方文档《核心概念 / 交易》：https://solana.com/zh/docs/core/transactions

交易是 Solana 上的“原子执行单元”。一笔交易可以包含多个指令，并在链上要么全部成功，要么全部失败回滚。

官方要点：

- 交易包含 **签名（signatures）** 与 **消息（message）**
- message 包含：账户地址列表、最近区块哈希（recent blockhash）、已编译指令（compiled instructions）
- 交易最大大小为 **1232 字节**（因此账户数量与指令数量都受限）

### 2.6 费用（Fees）与计算预算（Compute Units）

> 参考：Solana 官方文档《核心概念 / 费用》：https://solana.com/zh/docs/core/fees

Solana 的手续费与签名数量、以及你请求的计算预算相关。官方文档给出的一个常见基准是：

- 基础手续费：按 **每个签名**收取（常见值 5,000 lamports/签名；具体以链上参数与集群为准）

对本项目的意义：

- `request_withdrawal / approve_withdrawal / execute_withdrawal` 都需要发交易，都会产生手续费
- 多签/m-of-n 会提高交易复杂度与签名数量，成本会增加

### 2.7 PDA（Program Derived Address）是什么？

> 参考：Solana 官方文档《核心概念 / PDA》：https://solana.com/zh/docs/core/pda

PDA 是一种由程序派生出来的地址，生成方式由：

- `seeds`（若干字节数组片段）
- `programId`

共同确定。

官方文档强调：

- PDA **没有对应的私钥**
- 程序可以在需要时通过 `invoke_signed` “代表 PDA 签名”

本项目使用 PDA 的位置：

- `Vault`：PDA（状态账户）
- `vault_authority`：PDA（0-data system account，用来持有 SOL 并作为转账 `from`）
- `WhitelistEntry`：PDA（按 vault + recipient 唯一定位）

### 2.8 CPI（Cross-Program Invocation，跨程序调用）

> 参考：Solana 官方文档《核心概念 / CPI》：https://solana.com/zh/docs/core/cpi

CPI 指一个程序通过 `invoke` 或 `invoke_signed` 去调用另一个程序。

官方要点：

- **签名者（signers）和可写权限（writable）会传递给被调用方**
- 最大指令调用栈深度为 **5**（包含顶层指令 + CPI）

Anchor 中大量“看起来像函数调用”的操作，底层其实都是 CPI，例如：

- `system_program::transfer`
- `system_instruction::create_account`

### 2.9 为什么我们需要两个账户：`Vault` 和 `vault_authority`

这是本项目里最重要也最容易踩坑的点。

- `Vault`：程序账户（Program-owned Account），存策略、owner、guardian 等数据
- `vault_authority`：0-data system account PDA，只用来持有 SOL

关键原因：

- `system_program::transfer` 的 `from` 账户必须是 **system account 且 data 为空（0 data length）**
- 如果尝试从带数据的程序账户直接当作 `from` 转账，会触发运行时错误：`Transfer: from must not carry data`

因此本项目采用“状态账户 + 资金托管账户”分离：

- SOL 存在 `vault_authority`
- 风控与状态保存在 `Vault`
- 执行提款时由程序用 `invoke_signed` 对 `vault_authority` 发起转账

### 2.10 Rent（租金）与关闭账户回收 rent

Solana 账户需要支付一定 lamports 才能长期存在（租金机制）。

当我们创建 `Withdrawal` 这种“临时订单/提款单”账户时，会占用 rent。

当提款单完成（executed）后，我们可以把提款单账户 `close` 掉：

- 该账户被删除
- 账户上的 lamports（rent）自动退回给指定账户（本项目退回给 owner）

这在链上非常常见，相当于“订单完成后删除记录并退押金”。

---

## 3. 程序流程图（总览与提款工作流）

### 3.1 合约模块总览（账户与指令关系）

```mermaid
flowchart TB
  subgraph Accounts[链上账户]
    VaultPDA[Vault(PDA)\n状态: owner guardian policy stats nonce]
    AuthPDA[vault_authority(PDA)\nSystem Account (space=0)\n持有 SOL]
    WLEntry[WhitelistEntry(PDA)\n(vault, recipient)]
    WD[Withdrawal(普通账户)\n请求单/审批/执行状态]
  end

  subgraph Instructions[核心指令]
    IInit[initialize_vault]
    IDeposit[deposit]
    IPolicy[set_policy]
    IWL[set_whitelist]
    IRequest[request_withdrawal]
    IApprove[approve_withdrawal]
    IExec[execute_withdrawal]
    IClose[close_withdrawal]
  end

  IInit --> VaultPDA
  IInit --> AuthPDA

  IDeposit --> AuthPDA

  IPolicy --> VaultPDA
  IWL --> WLEntry
  IRequest --> WD

  IApprove --> WD

  IExec --> AuthPDA
  IExec --> WD

  IClose --> WD
```

### 3.2 提款工作流（状态机）

```mermaid
stateDiagram-v2
  [*] --> Funded: deposit(lamports)

  Funded --> Requested: request_withdrawal\n(owner)
  Requested --> Approved: approve_withdrawal\n(guardian)
  Approved --> Executed: execute_withdrawal\n(anyone/relayer)
  Executed --> Closed: close_withdrawal\n(owner)

  Requested --> Requested: (可扩展: owner 取消/修改) 
  Approved --> Approved: (可扩展: 多 guardian 累计批准)
```

---

## 4. 系统设计：角色、流程与策略

### 4.1 角色

- **Owner（所有者）**：
  - 拥有策略设置权
  - 发起提款请求
  - 可关闭提款单回收 rent
- **Guardian（守护者/风控）**：
  - 对提款进行审批（第二签）
  - 可以是：硬件钱包、手机端钱包、企业风控账户、甚至多签地址（未来可扩展）
- **Recipient（收款方）**：
  - Vault 资金最终收款地址
- **Relayer（执行者，可选）**：
  - 在本项目中，执行提款并不强制需要 owner/guardian 再签一次
  - 可由 Agent 或任何人触发执行（满足审批与策略即可）

### 4.2 风控策略 Policy

`Policy` 结构体包含：

- `paused`：紧急冻结开关
- `daily_limit_lamports`：窗口额度上限
- `window_seconds`：窗口长度（秒）
- `whitelist_enabled`：是否启用白名单

### 4.3 核心流程（提款）

1. **存钱**：任何人都可以 deposit 到 `vault_authority`
2. **发起提款**（Owner）：`request_withdrawal`
   - 校验策略（冻结/白名单/额度）
   - 创建 Withdrawal 账户（非 PDA，用 Keypair init）
3. **审批提款**（Guardian）：`approve_withdrawal`
4. **执行提款**：`execute_withdrawal`
   - 再校验窗口额度并扣账
   - 从 `vault_authority` 转账到 recipient
5. **关闭提款单**：`close_withdrawal`
   - 只有 executed 后允许
   - 关闭后 rent 退到 owner

---

## 5. 智能合约说明（Anchor/Rust）

合约入口在：

- `programs/wallet_guardian/src/lib.rs`

### 5.1 账户模型

#### 5.1.1 `Vault`（状态账户，PDA）

- PDA：`["vault", owner]`
- 存储：
  - `owner` / `guardian`
  - `policy`
  - `stats`（窗口统计）
  - `withdrawal_nonce`（提款单编号自增）
  - `authority_bump`（vault_authority 的 bump）

#### 5.1.2 `vault_authority`（资金托管账户，PDA）

- PDA：`["vault_authority", vault]`
- 类型：`UncheckedAccount`（但必须是 **0-data system account**）
- 创建方式：在 `initialize_vault` 里用 `system_instruction::create_account` 创建，`space=0`。

#### 5.1.3 `WhitelistEntry`（白名单条目，PDA）

- PDA：`["whitelist", vault, recipient]`
- 存储：允许或禁止

#### 5.1.4 `Withdrawal`（提款单，普通 init 账户）

- 非 PDA：由客户端生成 Keypair
- 存储：vault、recipient、金额、审批状态、executed 状态等

### 5.2 关键指令与方法

#### 5.2.1 `initialize_vault(args)`

作用：创建 Vault + 创建 vault_authority（0-data system account PDA）

要点：

- 校验参数
- 写入 Vault 状态
- 通过 `invoke_signed` 创建 `vault_authority`：
  - payer 为 owner
  - space=0
  - owner=SystemProgram

#### 5.2.2 `deposit(lamports)`

- 从 payer 转入 `vault_authority`

#### 5.2.3 `set_policy(policy)`

- 仅 owner 可调用

#### 5.2.4 `set_whitelist(allowed)`

- 仅 owner 可调用
- 创建/写入 whitelist entry

#### 5.2.5 `request_withdrawal(lamports)`

- 仅 owner 可调用
- 校验：冻结/白名单/窗口额度
- 创建 withdrawal 账户并记录

#### 5.2.6 `approve_withdrawal()`

- 仅 guardian 可调用（要求 guardian signer 并与 vault.guardian 匹配）

#### 5.2.7 `execute_withdrawal()`

- 执行转账，from=`vault_authority`
- 使用 `invoke_signed`，seeds=`["vault_authority", vault]`

#### 5.2.8 `close_withdrawal()`（回收 rent）

- 仅 owner 可调用
- 要求 withdrawal 已 executed
- `#[account(close = owner)]` 自动将提款单账户 lamports 退回 owner

---

## 6. 事件（Events）与可审计性

合约会 emit 事件，例如：

- `VaultInitialized`
- `PolicyUpdated`
- `WhitelistSet`
- `Deposited`
- `WithdrawalRequested`
- `WithdrawalApproved`
- `WithdrawalExecuted`
- `WithdrawalClosed`

事件相当于“链上日志”，你可以用 indexer 或前端订阅这些事件构建仪表盘。

---

## 7. 测试（TypeScript / Anchor Mocha）

测试文件：

- `tests/wallet_guardian.ts`

覆盖用例：

1. **完整流程测试**：
   - initialize -> deposit -> whitelist -> request -> approve -> execute
2. **限额与冻结测试**：
   - 超限 request 必须失败
   - paused 后 request 必须失败
3. **close_withdrawal 回收 rent**：
   - executed 后 close
   - 断言 withdrawal 账户被删除（getAccountInfo == null）

测试能够帮助我们把合约当作一个“可验证的系统”，确保每次改动不破坏已有安全逻辑。

---

## 8. 如何运行（给零基础同学）

### 8.1 环境准备（概念）

你需要：

- Node.js + Yarn
- Rust 工具链
- Solana CLI
- Anchor

（本仓库已包含必要配置文件：`Anchor.toml`、`Cargo.toml`、`package.json` 等。）

### 8.2 运行测试

在项目根目录执行：

```bash
anchor test
```

它会自动完成：

- 编译合约
- 启动本地 Solana 测试验证器
- 部署合约到本地集群
- 运行 `tests/**/*.ts`

若看到 `3 passing`，说明合约和测试全部通过。

---

## 9. 安全性与局限（诚实说明）

本项目是课程设计 MVP，仍有可提升空间：

1. **guardian 单人审批**：目前是 1 guardian（可扩展 m-of-n）
2. **Withdrawal 非 PDA**：避免了 seeds/IDL 不一致，但地址不可预测；更工程化的做法是引入稳定 seed（如 hash）或链上 nonce PDA
3. **仅支持 SOL**：未支持 SPL Token
4. **更强的风控规则**：可加入 timelock、大额二次确认、黑名单、目的地风险评分等

---

## 10. 可继续迭代的方向（建议）

- 多 guardian + 阈值签名
- timelock（大额延迟执行）
- Agent 任务账单：Withdrawal 绑定 task_id / invoice_hash / memo
- 支持 SPL Token（Token Program / Associated Token Account）
- 前端控制台：策略可视化、提款单列表、事件订阅

---

## 11. 文件结构速览

- `programs/wallet_guardian/src/lib.rs`：核心合约
- `tests/wallet_guardian.ts`：端到端测试
- `target/idl/wallet_guardian.json`：IDL（自动生成）
- `target/types/wallet_guardian.ts`：TypeScript 类型（自动生成）

---

## 12. 结语

通过这个项目，我们把“把钱交给 AI Agent 使其自动消费”这件事，从一个高风险行为，改造成了一个：

- **链上可验证**
- **策略可约束**
- **可审计、可冻结、可回收**

的资金基础设施。

这类合约可以作为更大系统的底座：无论前端是 App、机器人、Agent 还是企业内部系统，只要遵守链上规则，就能安全地调用资金能力。
