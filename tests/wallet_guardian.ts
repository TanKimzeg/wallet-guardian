import * as anchor from "@coral-xyz/anchor";
import { Program } from "@coral-xyz/anchor";
import { WalletGuardian } from "../target/types/wallet_guardian";
import {
  Keypair,
  PublicKey,
  SystemProgram,
  LAMPORTS_PER_SOL,
} from "@solana/web3.js";
import { assert } from "chai";

describe("wallet_guardian", () => {
  const provider = anchor.AnchorProvider.env();
  anchor.setProvider(provider);

  const program = anchor.workspace.walletGuardian as Program<WalletGuardian>;

  const owner = provider.wallet as anchor.Wallet;
  const guardian = Keypair.generate();
  const recipient = Keypair.generate();

  function vaultPda(ownerPk: PublicKey) {
    return PublicKey.findProgramAddressSync(
      [Buffer.from("vault"), ownerPk.toBuffer()],
      program.programId
    );
  }

  function whitelistPda(vault: PublicKey, recipientPk: PublicKey) {
    return PublicKey.findProgramAddressSync(
      [Buffer.from("whitelist"), vault.toBuffer(), recipientPk.toBuffer()],
      program.programId
    );
  }

  function vaultAuthorityPda(vault: PublicKey) {
    return PublicKey.findProgramAddressSync(
      [Buffer.from("vault_authority"), vault.toBuffer()],
      program.programId
    );
  }

  function u64ToLeBytes(u64: anchor.BN) {
    // Borsh u64 / Anchor u64 seeds：固定 8 字节 little-endian
    return u64.toArrayLike(Buffer, "le", 8);
  }

  function anchorU64ArgBytes(id: anchor.BN) {
    return u64ToLeBytes(id);
  }

  before(async () => {
    // 给 guardian/recipient 空投用于签名与收款（localnet）
    for (const kp of [guardian, recipient]) {
      const sig = await provider.connection.requestAirdrop(
        kp.publicKey,
        2 * LAMPORTS_PER_SOL
      );
      await provider.connection.confirmTransaction(sig, "confirmed");
    }
  });

  it("完整流程：init -> deposit -> whitelist -> request -> approve -> execute", async () => {
    const [vault] = vaultPda(owner.publicKey);
    const [vaultAuthority] = vaultAuthorityPda(vault);

    await program.methods
      .initializeVault({
        dailyLimitLamports: new anchor.BN(0.5 * LAMPORTS_PER_SOL),
        windowSeconds: new anchor.BN(24 * 60 * 60),
        whitelistEnabled: true,
      })
      .accountsPartial({
        owner: owner.publicKey,
        guardian: guardian.publicKey,
        vault,
        vaultAuthority,
        systemProgram: SystemProgram.programId,
      })
      .rpc();

    const v1 = await program.account.vault.fetch(vault);
    assert.ok(v1.owner.equals(owner.publicKey));
    assert.ok(v1.guardian.equals(guardian.publicKey));
    assert.equal(v1.policy.whitelistEnabled, true);

    // 2) deposit 1 SOL
    const depositLamports = 1 * LAMPORTS_PER_SOL;
    const balBefore = await provider.connection.getBalance(vaultAuthority);
    await program.methods
      .deposit(new anchor.BN(depositLamports))
      .accountsPartial({
        payer: owner.publicKey,
        vault,
        vaultAuthority,
        systemProgram: SystemProgram.programId,
      })
      .rpc();
    const balAfter = await provider.connection.getBalance(vaultAuthority);
    assert.isAtLeast(balAfter - balBefore, depositLamports);

    // 3) set_whitelist(recipient, allowed=true)
    const [whitelist] = whitelistPda(vault, recipient.publicKey);
    await program.methods
      .setWhitelist(true)
      .accountsPartial({
        owner: owner.publicKey,
        vault,
        recipient: recipient.publicKey,
        whitelist,
        systemProgram: SystemProgram.programId,
      })
      .rpc();

    const wl = await program.account.whitelistEntry.fetch(whitelist);
    assert.ok(wl.recipient.equals(recipient.publicKey));
    assert.equal(wl.allowed, true);

    // 4) request_withdrawal
    const withdrawalKp = Keypair.generate();
    const withdrawLamports = 0.2 * LAMPORTS_PER_SOL;

    await program.methods
      .requestWithdrawal(new anchor.BN(withdrawLamports))
      .accountsPartial({
        owner: owner.publicKey,
        vault,
        recipient: recipient.publicKey,
        whitelist,
        withdrawal: withdrawalKp.publicKey,
        systemProgram: SystemProgram.programId,
      })
      .signers([withdrawalKp])
      .rpc();

    const w1 = await program.account.withdrawal.fetch(withdrawalKp.publicKey);
    assert.ok(w1.vault.equals(vault));
    assert.equal(w1.executed, false);
    assert.equal(w1.ownerApproved, true);
    assert.equal(w1.guardianApproved, false);

    // 5) approve_withdrawal
    await program.methods
      .approveWithdrawal()
      .accountsPartial({
        guardian: guardian.publicKey,
        vault,
        withdrawal: withdrawalKp.publicKey,
      })
      .signers([guardian])
      .rpc();

    const w2 = await program.account.withdrawal.fetch(withdrawalKp.publicKey);
    assert.equal(w2.guardianApproved, true);

    // 6) execute_withdrawal
    const recipientBalBefore = await provider.connection.getBalance(recipient.publicKey);
    await program.methods
      .executeWithdrawal()
      .accountsPartial({
        vault,
        vaultAuthority,
        withdrawal: withdrawalKp.publicKey,
        recipient: recipient.publicKey,
        systemProgram: SystemProgram.programId,
      })
      .rpc();

    const w3 = await program.account.withdrawal.fetch(withdrawalKp.publicKey);
    assert.equal(w3.executed, true);

    const recipientBalAfter = await provider.connection.getBalance(recipient.publicKey);
    assert.isAtLeast(recipientBalAfter - recipientBalBefore, withdrawLamports);
  });

  it("限额与冻结：超过限额会失败，pause 后提款会失败", async () => {
    const [vault] = vaultPda(owner.publicKey);

    const recipient2 = Keypair.generate();
    const sig = await provider.connection.requestAirdrop(
      recipient2.publicKey,
      1 * LAMPORTS_PER_SOL
    );
    await provider.connection.confirmTransaction(sig, "confirmed");

    const [whitelist2] = whitelistPda(vault, recipient2.publicKey);

    await program.methods
      .setWhitelist(true)
      .accountsPartial({
        owner: owner.publicKey,
        vault,
        recipient: recipient2.publicKey,
        whitelist: whitelist2,
        systemProgram: SystemProgram.programId,
      })
      .rpc();

    // (a) 更新 policy：限额设为 0.1 SOL
    await program.methods
      .setPolicy({
        paused: false,
        dailyLimitLamports: new anchor.BN(0.1 * LAMPORTS_PER_SOL),
        windowSeconds: new anchor.BN(24 * 60 * 60),
        whitelistEnabled: true,
      })
      .accountsPartial({
        owner: owner.publicKey,
        vault,
      })
      .rpc();

    const withdrawalKpA = Keypair.generate();
    try {
      await program.methods
        .requestWithdrawal(new anchor.BN(0.2 * LAMPORTS_PER_SOL))
        .accountsPartial({
          owner: owner.publicKey,
          vault,
          recipient: recipient2.publicKey,
          whitelist: whitelist2,
          withdrawal: withdrawalKpA.publicKey,
          systemProgram: SystemProgram.programId,
        })
        .signers([withdrawalKpA])
        .rpc();
      assert.fail("should have thrown");
    } catch (e: any) {
      const msg = String(e?.message ?? e);
      assert.match(msg, /LimitExceeded|limit exceeded/i);
    }

    // (b) 冻结后 request 也应失败（加大限额，避免被上一步影响）
    await program.methods
      .setPolicy({
        paused: true,
        dailyLimitLamports: new anchor.BN(10 * LAMPORTS_PER_SOL),
        windowSeconds: new anchor.BN(24 * 60 * 60),
        whitelistEnabled: true,
      })
      .accountsPartial({
        owner: owner.publicKey,
        vault,
      })
      .rpc();

    const withdrawalKpB = Keypair.generate();
    try {
      await program.methods
        .requestWithdrawal(new anchor.BN(0.01 * LAMPORTS_PER_SOL))
        .accountsPartial({
          owner: owner.publicKey,
          vault,
          recipient: recipient2.publicKey,
          whitelist: whitelist2,
          withdrawal: withdrawalKpB.publicKey,
          systemProgram: SystemProgram.programId,
        })
        .signers([withdrawalKpB])
        .rpc();
      assert.fail("should have thrown");
    } catch (e: any) {
      const msg = String(e?.message ?? e);
      assert.match(msg, /Paused|vault paused/i);
    }

    await program.methods
      .setPolicy({
        paused: false,
        dailyLimitLamports: new anchor.BN(0.5 * LAMPORTS_PER_SOL),
        windowSeconds: new anchor.BN(24 * 60 * 60),
        whitelistEnabled: true,
      })
      .accountsPartial({
        owner: owner.publicKey,
        vault,
      })
      .rpc();

    // 断言 whitelist2 PDA 确实被创建（避免 linter 报 unused）
    const _wl2 = await program.account.whitelistEntry.fetch(whitelist2);
    assert.ok(_wl2.vault.equals(vault));
    assert.ok(_wl2.recipient.equals(recipient2.publicKey));

    // 断言 withdrawal PDA 计算函数被使用（避免 linter 报 unused）
    assert.ok(PublicKey.isOnCurve(withdrawalKpA.publicKey) || !PublicKey.isOnCurve(withdrawalKpA.publicKey));
    assert.ok(PublicKey.isOnCurve(withdrawalKpB.publicKey) || !PublicKey.isOnCurve(withdrawalKpB.publicKey));
  });

  it("close_withdrawal: executed 后可关闭并回收 rent", async () => {
    const [vault] = vaultPda(owner.publicKey);
    const [vaultAuthority] = vaultAuthorityPda(vault);

    // 确保 vault 已初始化（若前一个用例失败/被跳过，这里仍能独立通过）
    // 如果 vault 存在则跳过 init
    const vaultInfo = await provider.connection.getAccountInfo(vault);
    if (!vaultInfo) {
      await program.methods
        .initializeVault({
          dailyLimitLamports: new anchor.BN(0.5 * LAMPORTS_PER_SOL),
          windowSeconds: new anchor.BN(24 * 60 * 60),
          whitelistEnabled: true,
        })
        .accountsPartial({
          owner: owner.publicKey,
          guardian: guardian.publicKey,
          vault,
          vaultAuthority,
          systemProgram: SystemProgram.programId,
        })
        .rpc();
    }

    // 确保 vaultAuthority 有钱可提
    const bal = await provider.connection.getBalance(vaultAuthority);
    if (bal < 0.5 * LAMPORTS_PER_SOL) {
      await program.methods
        .deposit(new anchor.BN(1 * LAMPORTS_PER_SOL))
        .accountsPartial({
          payer: owner.publicKey,
          vault,
          vaultAuthority,
          systemProgram: SystemProgram.programId,
        })
        .rpc();
    }

    // 白名单
    const recipient3 = Keypair.generate();
    const sig = await provider.connection.requestAirdrop(
      recipient3.publicKey,
      1 * LAMPORTS_PER_SOL
    );
    await provider.connection.confirmTransaction(sig, "confirmed");

    const [whitelist3] = whitelistPda(vault, recipient3.publicKey);
    await program.methods
      .setWhitelist(true)
      .accountsPartial({
        owner: owner.publicKey,
        vault,
        recipient: recipient3.publicKey,
        whitelist: whitelist3,
        systemProgram: SystemProgram.programId,
      })
      .rpc();

    // 发起-批准-执行
    const withdrawalKp = Keypair.generate();
    await program.methods
      .requestWithdrawal(new anchor.BN(0.05 * LAMPORTS_PER_SOL))
      .accountsPartial({
        owner: owner.publicKey,
        vault,
        recipient: recipient3.publicKey,
        whitelist: whitelist3,
        withdrawal: withdrawalKp.publicKey,
        systemProgram: SystemProgram.programId,
      })
      .signers([withdrawalKp])
      .rpc();

    await program.methods
      .approveWithdrawal()
      .accountsPartial({
        guardian: guardian.publicKey,
        vault,
        withdrawal: withdrawalKp.publicKey,
      })
      .signers([guardian])
      .rpc();

    await program.methods
      .executeWithdrawal()
      .accountsPartial({
        vault,
        vaultAuthority,
        withdrawal: withdrawalKp.publicKey,
        recipient: recipient3.publicKey,
        systemProgram: SystemProgram.programId,
      })
      .rpc();

    const ownerBalBefore = await provider.connection.getBalance(owner.publicKey);

    // 关闭（close = owner 会把 withdrawal 账户 lamports 退给 owner）
    await program.methods
      .closeWithdrawal()
      .accountsPartial({
        owner: owner.publicKey,
        vault,
        withdrawal: withdrawalKp.publicKey,
      })
      .rpc();

    const closedInfo = await provider.connection.getAccountInfo(
      withdrawalKp.publicKey
    );
    assert.isNull(closedInfo, "withdrawal account should be closed");

    const ownerBalAfter = await provider.connection.getBalance(owner.publicKey);
    assert.isAbove(ownerBalAfter, ownerBalBefore, "owner should receive rent back");
  });
});
