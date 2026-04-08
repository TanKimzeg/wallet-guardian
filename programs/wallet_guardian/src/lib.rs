use anchor_lang::prelude::*;

declare_id!("91DjMqwLqLmghSuJxFyDvtYPSnE3QXchjV95AnfeT5Yv");

pub const VAULT_AUTHORITY_SEED: &[u8] = b"vault_authority";

#[program]
pub mod wallet_guardian {
    use super::*;

    /// 创建一个“Agent 金库”(Vault)：由 owner 控制策略、由 guardian 共同守护。
    pub fn initialize_vault(
        ctx: Context<InitializeVault>,
        args: InitializeVaultArgs,
    ) -> Result<()> {
        require!(args.daily_limit_lamports > 0, GuardianError::InvalidArgument);
        require!(args.window_seconds > 0, GuardianError::InvalidArgument);

        // 先缓存 key（避免后续 &mut vault 与不可变借用冲突）
        let owner_key = ctx.accounts.owner.key();
        let guardian_key = ctx.accounts.guardian.key();
        let vault_key = ctx.accounts.vault.key();

        let vault = &mut ctx.accounts.vault;
        vault.owner = owner_key;
        vault.guardian = guardian_key;
        vault.bump = ctx.bumps.vault;
        vault.authority_bump = ctx.bumps.vault_authority;
        vault.policy = Policy {
            paused: false,
            daily_limit_lamports: args.daily_limit_lamports,
            window_seconds: args.window_seconds,
            whitelist_enabled: args.whitelist_enabled,
        };
        vault.stats = SpendWindow {
            window_start_ts: 0,
            spent_in_window: 0,
        };
        vault.withdrawal_nonce = 0;

        // 初始化 vault_authority 为“0 data 的 system account”，仅用于持有 lamports。
        let rent = Rent::get()?;
        let lamports = rent.minimum_balance(0);
        let seeds: &[&[u8]] = &[
            VAULT_AUTHORITY_SEED,
            vault_key.as_ref(),
            &[ctx.bumps.vault_authority],
        ];
        let ix = anchor_lang::solana_program::system_instruction::create_account(
            &owner_key,
            &ctx.accounts.vault_authority.key(),
            lamports,
            0,
            &System::id(),
        );
        anchor_lang::solana_program::program::invoke_signed(
            &ix,
            &[
                ctx.accounts.owner.to_account_info(),
                ctx.accounts.vault_authority.to_account_info(),
                ctx.accounts.system_program.to_account_info(),
            ],
            &[seeds],
        )?;

        emit!(VaultInitialized {
            vault: vault.key(),
            owner: vault.owner,
            guardian: vault.guardian,
            daily_limit_lamports: vault.policy.daily_limit_lamports,
        });
        Ok(())
    }

    /// owner 更新策略（例如：每日限额、是否启用白名单、冻结/恢复）。
    pub fn set_policy(ctx: Context<SetPolicy>, policy: Policy) -> Result<()> {
        require_keys_eq!(
            ctx.accounts.vault.owner,
            ctx.accounts.owner.key(),
            GuardianError::Unauthorized
        );
        require!(policy.window_seconds > 0, GuardianError::InvalidArgument);
        require!(
            policy.daily_limit_lamports > 0,
            GuardianError::InvalidArgument
        );

        ctx.accounts.vault.policy = policy;
        emit!(PolicyUpdated {
            vault: ctx.accounts.vault.key(),
            owner: ctx.accounts.owner.key(),
        });
        Ok(())
    }

    /// owner 管理白名单（可选开启）：将某 recipient 标记为允许。
    pub fn set_whitelist(ctx: Context<SetWhitelist>, allowed: bool) -> Result<()> {
        require_keys_eq!(
            ctx.accounts.vault.owner,
            ctx.accounts.owner.key(),
            GuardianError::Unauthorized
        );
        let entry = &mut ctx.accounts.whitelist;
        entry.vault = ctx.accounts.vault.key();
        entry.recipient = ctx.accounts.recipient.key();
        entry.allowed = allowed;
        entry.bump = ctx.bumps.whitelist;

        emit!(WhitelistSet {
            vault: entry.vault,
            recipient: entry.recipient,
            allowed,
        });
        Ok(())
    }

    /// 任意人可向 vault 转入 SOL（例如：Agent 收入归集/资金准备金）。
    pub fn deposit(ctx: Context<Deposit>, lamports: u64) -> Result<()> {
        require!(lamports > 0, GuardianError::InvalidArgument);
        let ix = anchor_lang::solana_program::system_instruction::transfer(
            &ctx.accounts.payer.key(),
            &ctx.accounts.vault_authority.key(),
            lamports,
        );
        anchor_lang::solana_program::program::invoke(
            &ix,
            &[
                ctx.accounts.payer.to_account_info(),
                ctx.accounts.vault_authority.to_account_info(),
                ctx.accounts.system_program.to_account_info(),
            ],
        )?;

        emit!(Deposited {
            vault: ctx.accounts.vault.key(),
            from: ctx.accounts.payer.key(),
            lamports,
        });
        Ok(())
    }

    /// 发起提取：owner 创建一个待审批的 Withdrawal；若策略要求白名单则校验。
    pub fn request_withdrawal(
        ctx: Context<RequestWithdrawal>,
        lamports: u64,
    ) -> Result<()> {
        require!(lamports > 0, GuardianError::InvalidArgument);
        require!(!ctx.accounts.vault.policy.paused, GuardianError::Paused);
        require_keys_eq!(ctx.accounts.vault.owner, ctx.accounts.owner.key(), GuardianError::Unauthorized);

        if ctx.accounts.vault.policy.whitelist_enabled {
            require!(ctx.accounts.whitelist.allowed, GuardianError::NotWhitelisted);
            require_keys_eq!(ctx.accounts.whitelist.recipient, ctx.accounts.recipient.key(), GuardianError::NotWhitelisted);
        }

        let now_ts = Clock::get()?.unix_timestamp;
        check_and_update_window_preview(&ctx.accounts.vault, lamports, now_ts)?;

        // 自增 nonce，用作提款单编号
        let vault = &mut ctx.accounts.vault;
        vault.withdrawal_nonce = vault
            .withdrawal_nonce
            .checked_add(1)
            .ok_or(GuardianError::MathOverflow)?;

        let w = &mut ctx.accounts.withdrawal;
        w.vault = vault.key();
        w.owner = ctx.accounts.owner.key();
        w.recipient = ctx.accounts.recipient.key();
        w.lamports = lamports;
        w.created_ts = now_ts;
        w.executed = false;
        w.owner_approved = true;
        w.guardian_approved = false;
        w.withdrawal_id = vault.withdrawal_nonce;

        emit!(WithdrawalRequested {
            vault: w.vault,
            withdrawal: w.key(),
            owner: w.owner,
            recipient: w.recipient,
            lamports,
        });
        Ok(())
    }

    /// 关闭提款单回收 rent（通常在 executed 后，由 owner 关闭）。
    pub fn close_withdrawal(ctx: Context<CloseWithdrawal>) -> Result<()> {
        require_keys_eq!(
            ctx.accounts.vault.owner,
            ctx.accounts.owner.key(),
            GuardianError::Unauthorized
        );
        require!(ctx.accounts.withdrawal.executed, GuardianError::NotExecuted);

        emit!(WithdrawalClosed {
            vault: ctx.accounts.vault.key(),
            withdrawal: ctx.accounts.withdrawal.key(),
            owner: ctx.accounts.owner.key(),
            lamports_refunded_to: ctx.accounts.owner.key(),
        });
        Ok(())
    }

    /// guardian 对某笔提取进行批准。
    pub fn approve_withdrawal(ctx: Context<ApproveWithdrawal>) -> Result<()> {
        require_keys_eq!(
            ctx.accounts.vault.guardian,
            ctx.accounts.guardian.key(),
            GuardianError::Unauthorized
        );
        require!(!ctx.accounts.vault.policy.paused, GuardianError::Paused);
        require!(
            !ctx.accounts.withdrawal.executed,
            GuardianError::AlreadyExecuted
        );

        ctx.accounts.withdrawal.guardian_approved = true;
        emit!(WithdrawalApproved {
            vault: ctx.accounts.vault.key(),
            withdrawal: ctx.accounts.withdrawal.key(),
            guardian: ctx.accounts.guardian.key(),
        });
        Ok(())
    }

    /// 执行提取：需要 owner + guardian 已批准，且满足窗口限额。
    pub fn execute_withdrawal(ctx: Context<ExecuteWithdrawal>) -> Result<()> {
        require!(!ctx.accounts.vault.policy.paused, GuardianError::Paused);
        require!(
            !ctx.accounts.withdrawal.executed,
            GuardianError::AlreadyExecuted
        );
        require!(
            ctx.accounts.withdrawal.owner_approved,
            GuardianError::MissingApproval
        );
        require!(
            ctx.accounts.withdrawal.guardian_approved,
            GuardianError::MissingApproval
        );

        // recipient 必须与请求一致（防止被替换）
        require_keys_eq!(
            ctx.accounts.withdrawal.recipient,
            ctx.accounts.recipient.key(),
            GuardianError::InvalidArgument
        );

        // 窗口限额：在 execute 时落账
        let now_ts = Clock::get()?.unix_timestamp;
        update_window_and_charge(
            &mut ctx.accounts.vault,
            ctx.accounts.withdrawal.lamports,
            now_ts,
        )?;

        // 从 vault 转账给 recipient：vault 作为 PDA 需要签名
        let vault_key = ctx.accounts.vault.key();
        let seeds: &[&[u8]] = &[
            b"vault_authority",
            vault_key.as_ref(),
            &[ctx.accounts.vault.authority_bump],
        ];
        let ix = anchor_lang::solana_program::system_instruction::transfer(
            &ctx.accounts.vault_authority.key(),
            &ctx.accounts.recipient.key(),
            ctx.accounts.withdrawal.lamports,
        );
        anchor_lang::solana_program::program::invoke_signed(
            &ix,
            &[
                ctx.accounts.vault_authority.to_account_info(),
                ctx.accounts.recipient.to_account_info(),
                ctx.accounts.system_program.to_account_info(),
            ],
            &[seeds],
        )?;

        ctx.accounts.withdrawal.executed = true;

        emit!(WithdrawalExecuted {
            vault: ctx.accounts.vault.key(),
            withdrawal: ctx.accounts.withdrawal.key(),
            recipient: ctx.accounts.recipient.key(),
            lamports: ctx.accounts.withdrawal.lamports,
        });
        Ok(())
    }
}

// -------------------------
// Accounts
// -------------------------

#[derive(AnchorSerialize, AnchorDeserialize, Clone)]
pub struct InitializeVaultArgs {
    pub daily_limit_lamports: u64,
    pub window_seconds: i64,
    pub whitelist_enabled: bool,
}

#[account]
pub struct Vault {
    pub owner: Pubkey,
    pub guardian: Pubkey,
    pub bump: u8,
    pub authority_bump: u8,
    pub policy: Policy,
    pub stats: SpendWindow,
    pub withdrawal_nonce: u64,
}

impl Vault {
    pub const SPACE: usize = 8 + 32 + 32 + 1 + 1 + Policy::SPACE + SpendWindow::SPACE + 8;
}

/// 无数据的资金托管 PDA（仅持有 lamports；必须是 data_len=0 的 system account）
/// 注意：不能用 #[account] 初始化成程序账户，否则 data_len>0，system transfer 会失败。
#[account]
pub struct VaultAuthority {}

impl VaultAuthority {
    pub const SPACE: usize = 8;
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct Policy {
    pub paused: bool,
    pub daily_limit_lamports: u64,
    pub window_seconds: i64,
    pub whitelist_enabled: bool,
}

impl Policy {
    pub const SPACE: usize = 1 + 8 + 8 + 1;
}

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy)]
pub struct SpendWindow {
    pub window_start_ts: i64,
    pub spent_in_window: u64,
}

impl SpendWindow {
    pub const SPACE: usize = 8 + 8;
}

#[account]
pub struct WhitelistEntry {
    pub vault: Pubkey,
    pub recipient: Pubkey,
    pub allowed: bool,
    pub bump: u8,
}

impl WhitelistEntry {
    pub const SPACE: usize = 8 + 32 + 32 + 1 + 1;
}

#[account]
pub struct Withdrawal {
    pub vault: Pubkey,
    pub owner: Pubkey,
    pub recipient: Pubkey,
    pub lamports: u64,
    pub created_ts: i64,
    pub executed: bool,
    pub owner_approved: bool,
    pub guardian_approved: bool,
    pub withdrawal_id: u64,
}

impl Withdrawal {
    pub const SPACE: usize = 8 + 32 + 32 + 32 + 8 + 8 + 1 + 1 + 1 + 8;
}

#[derive(Accounts)]
pub struct InitializeVault<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,

    /// CHECK: guardian 仅作为一个公钥被记录到 `Vault.guardian`。
    pub guardian: UncheckedAccount<'info>,

    #[account(
        init,
        payer = owner,
        space = Vault::SPACE,
        seeds = [b"vault", owner.key().as_ref()],
        bump
    )]
    pub vault: Account<'info, Vault>,

    /// CHECK: vault_authority 是 PDA 派生出的“0 data system account”，仅用于持有 lamports。
    /// 在 initialize_vault 中通过 system_program::create_account + invoke_signed 创建，owner 为 payer。
    #[account(
        mut,
        seeds = [VAULT_AUTHORITY_SEED, vault.key().as_ref()],
        bump
    )]
    pub vault_authority: UncheckedAccount<'info>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct SetPolicy<'info> {
    pub owner: Signer<'info>,

    #[account(
        mut,
        seeds = [b"vault", owner.key().as_ref()],
        bump = vault.bump
    )]
    pub vault: Account<'info, Vault>,
}

#[derive(Accounts)]
pub struct SetWhitelist<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,

    #[account(
        seeds = [b"vault", owner.key().as_ref()],
        bump = vault.bump
    )]
    pub vault: Account<'info, Vault>,

    /// 允许/拒绝的目标地址
    /// CHECK: recipient 仅用于派生白名单 PDA（seeds）并写入 `WhitelistEntry.recipient`；不读取/写入其账户数据。
    pub recipient: UncheckedAccount<'info>,

    #[account(
        init,
        payer = owner,
        space = WhitelistEntry::SPACE,
        seeds = [b"whitelist", vault.key().as_ref(), recipient.key().as_ref()],
        bump
    )]
    pub whitelist: Account<'info, WhitelistEntry>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Deposit<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,

    #[account(
        seeds = [b"vault", vault.owner.as_ref()],
        bump = vault.bump
    )]
    pub vault: Account<'info, Vault>,

    /// CHECK: 0 data system account PDA，用作 lamports 托管账户。
    #[account(
        mut,
        seeds = [VAULT_AUTHORITY_SEED, vault.key().as_ref()],
        bump = vault.authority_bump
    )]
    pub vault_authority: UncheckedAccount<'info>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
#[instruction(withdrawal_id: u64)]
pub struct RequestWithdrawal<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,

    #[account(
        mut,
        seeds = [b"vault", owner.key().as_ref()],
        bump = vault.bump
    )]
    pub vault: Account<'info, Vault>,

    /// CHECK: recipient 仅作为提款目标公钥使用；在 handler 中写入 Withdrawal.recipient，执行时做一致性校验。
    pub recipient: UncheckedAccount<'info>,

    #[account(
        seeds = [b"whitelist", vault.key().as_ref(), recipient.key().as_ref()],
        bump = whitelist.bump
    )]
    pub whitelist: Account<'info, WhitelistEntry>,

    #[account(
        init,
        payer = owner,
        space = Withdrawal::SPACE
    )]
    pub withdrawal: Account<'info, Withdrawal>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct ApproveWithdrawal<'info> {
    pub guardian: Signer<'info>,

    #[account(
        seeds = [b"vault", vault.owner.as_ref()],
        bump = vault.bump
    )]
    pub vault: Account<'info, Vault>,

    #[account(
        mut,
        has_one = vault
    )]
    pub withdrawal: Account<'info, Withdrawal>,
}

#[derive(Accounts)]
pub struct ExecuteWithdrawal<'info> {
    #[account(
        mut,
        seeds = [b"vault", vault.owner.as_ref()],
        bump = vault.bump
    )]
    pub vault: Account<'info, Vault>,

    /// CHECK: 0 data system account PDA，用作 system transfer 的 from。
    #[account(
        mut,
        seeds = [VAULT_AUTHORITY_SEED, vault.key().as_ref()],
        bump = vault.authority_bump
    )]
    pub vault_authority: UncheckedAccount<'info>,

    #[account(
        mut,
        has_one = vault
    )]
    pub withdrawal: Account<'info, Withdrawal>,

    /// CHECK: recipient 仅作为 system_program::transfer 的目标账户。
    #[account(mut)]
    pub recipient: UncheckedAccount<'info>,

    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct CloseWithdrawal<'info> {
    pub owner: Signer<'info>,

    #[account(
        seeds = [b"vault", owner.key().as_ref()],
        bump = vault.bump
    )]
    pub vault: Account<'info, Vault>,

    #[account(
        mut,
        has_one = vault,
        close = owner
    )]
    pub withdrawal: Account<'info, Withdrawal>,
}

// -------------------------
// Helpers (limit window)
// -------------------------

fn check_and_update_window_preview(vault: &Vault, lamports: u64, now_ts: i64) -> Result<()> {
    // 纯校验：不改变状态
    let window_start_ts = vault.stats.window_start_ts;
    let spent = vault.stats.spent_in_window;
    let window = vault.policy.window_seconds;

    let (effective_start, effective_spent) =
        if window_start_ts == 0 || now_ts.saturating_sub(window_start_ts) >= window {
            (now_ts, 0u64)
        } else {
            (window_start_ts, spent)
        };

    let _ = effective_start; // 仅用于表达“窗口重置”语义，避免未使用告警

    let new_spent = effective_spent
        .checked_add(lamports)
        .ok_or(GuardianError::MathOverflow)?;
    require!(
        new_spent <= vault.policy.daily_limit_lamports,
        GuardianError::LimitExceeded
    );
    Ok(())
}

fn update_window_and_charge(vault: &mut Vault, lamports: u64, now_ts: i64) -> Result<()> {
    let window = vault.policy.window_seconds;
    if vault.stats.window_start_ts == 0
        || now_ts.saturating_sub(vault.stats.window_start_ts) >= window
    {
        vault.stats.window_start_ts = now_ts;
        vault.stats.spent_in_window = 0;
    }

    vault.stats.spent_in_window = vault
        .stats
        .spent_in_window
        .checked_add(lamports)
        .ok_or(GuardianError::MathOverflow)?;

    require!(
        vault.stats.spent_in_window <= vault.policy.daily_limit_lamports,
        GuardianError::LimitExceeded
    );
    Ok(())
}

// -------------------------
// Events
// -------------------------

#[event]
pub struct VaultInitialized {
    pub vault: Pubkey,
    pub owner: Pubkey,
    pub guardian: Pubkey,
    pub daily_limit_lamports: u64,
}

#[event]
pub struct PolicyUpdated {
    pub vault: Pubkey,
    pub owner: Pubkey,
}

#[event]
pub struct WhitelistSet {
    pub vault: Pubkey,
    pub recipient: Pubkey,
    pub allowed: bool,
}

#[event]
pub struct Deposited {
    pub vault: Pubkey,
    pub from: Pubkey,
    pub lamports: u64,
}

#[event]
pub struct WithdrawalRequested {
    pub vault: Pubkey,
    pub withdrawal: Pubkey,
    pub owner: Pubkey,
    pub recipient: Pubkey,
    pub lamports: u64,
}

#[event]
pub struct WithdrawalApproved {
    pub vault: Pubkey,
    pub withdrawal: Pubkey,
    pub guardian: Pubkey,
}

#[event]
pub struct WithdrawalExecuted {
    pub vault: Pubkey,
    pub withdrawal: Pubkey,
    pub recipient: Pubkey,
    pub lamports: u64,
}

#[event]
pub struct WithdrawalClosed {
    pub vault: Pubkey,
    pub withdrawal: Pubkey,
    pub owner: Pubkey,
    pub lamports_refunded_to: Pubkey,
}

// -------------------------
// Errors
// -------------------------

#[error_code]
pub enum GuardianError {
    #[msg("unauthorized")]
    Unauthorized,
    #[msg("vault paused")]
    Paused,
    #[msg("limit exceeded")]
    LimitExceeded,
    #[msg("not whitelisted")]
    NotWhitelisted,
    #[msg("invalid argument")]
    InvalidArgument,
    #[msg("already executed")]
    AlreadyExecuted,
    #[msg("missing approval")]
    MissingApproval,
    #[msg("math overflow")]
    MathOverflow,
    #[msg("withdrawal not executed")]
    NotExecuted,
}
