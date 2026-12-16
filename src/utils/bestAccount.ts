/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { Account } from '../types/account';
import { findQuotaModel } from '../config/modelConfig';
import { getBucketPercentage, getAccountCycleReset } from './quota';

export interface RecommendedAccountResult {
    account: Account | null;
    geminiScore: number;
    claudeScore: number;
    weeklyScore: number;
    hasSafeBuffer: boolean;
    remainingMinutes: number;
}

export interface BestAccountOptions {
    /** 
     * Target category for selection:
     * - 'gemini': Select best account optimized for Gemini (Default)
     * - 'claude': Select best account optimized for Claude (prioritizes Opus/Sonnet)
     * - 'both': Compare overall highest
     */
    category?: 'gemini' | 'claude' | 'both';
    /** Minimum remaining minutes on 5h cycle to be considered in safe buffer (default: 20) */
    minResetMinutes?: number;
    /** Preferred Claude model filter if evaluating Claude (default: 'claude-opus') */
    targetClaudeModel?: string;
    /** Specific account IDs to exclude from recommendation (e.g. accounts already active in other slots) */
    excludedAccountIds?: (string | null | undefined)[];
    /** Minimum quota percentage required to be considered a viable standby account (default: 15) */
    minQuotaThreshold?: number;
}

export interface ScoredCandidate {
    account: Account;
    fiveHourScore: number;
    weeklyScore: number;
    claudeScore: number;
    claudeWeeklyScore: number;
    geminiResetMinutes: number;
    geminiSafeBuffer: boolean;
    claudeResetMinutes: number;
    claudeSafeBuffer: boolean;
}

/**
 * Calculates the optimal recommended account based on real-time 5-hour quota,
 * safe reset window buffer (> 20m), and weekly quota tiebreakers (> 1% threshold).
 */
export function getRecommendedBestAccount(
    accounts: Account[],
    currentAccountId?: string,
    options: BestAccountOptions = {}
): RecommendedAccountResult {
    const {
        category = 'gemini',
        minResetMinutes = 20,
        targetClaudeModel = 'claude-opus',
        excludedAccountIds = [],
        minQuotaThreshold = 15,
    } = options;

    const excludedSet = new Set(
        [currentAccountId, ...excludedAccountIds].filter((id): id is string => Boolean(id))
    );

    let candidates = accounts.filter(
        a => !excludedSet.has(a.id) && !a.disabled && !a.proxy_disabled && !a.validation_blocked && !a.quota?.is_forbidden
    );

    // If all candidates are excluded because they are active elsewhere, allow non-current accounts
    if (candidates.length === 0 && currentAccountId) {
        candidates = accounts.filter(
            a => a.id !== currentAccountId && !a.disabled && !a.proxy_disabled && !a.validation_blocked && !a.quota?.is_forbidden
        );
    }

    if (candidates.length === 0) {
        return {
            account: null,
            geminiScore: 0,
            claudeScore: 0,
            weeklyScore: 0,
            hasSafeBuffer: true,
            remainingMinutes: 0,
        };
    }

    const scored: ScoredCandidate[] = candidates.map(a => {
        // ── 1. Gemini Quota Calculation ──────────────────────────────────────
        // In Google Antigravity, Flash and Pro draw from the unified Gemini token bucket.
        const pro5h = findQuotaModel(a.quota?.models, 'gemini-pro')?.percentage ?? null;
        const flash5h = findQuotaModel(a.quota?.models, 'gemini-flash')?.percentage ?? null;
        const weeklyGroup = getBucketPercentage(a.quota?.quota_groups, 'gemini', 'weekly');
        const fiveHourGroup = getBucketPercentage(a.quota?.quota_groups, 'gemini', '5h');

        const modelScore = pro5h ?? flash5h ?? fiveHourGroup ?? 0;
        let fiveHourScore = Math.min(
            fiveHourGroup ?? modelScore,
            weeklyGroup ?? 100,
            modelScore
        );
        const weeklyScore = weeklyGroup ?? 0;

        // Disqualify if weekly quota is depleted (< 1%) or effective score is 0
        if ((weeklyGroup !== null && weeklyGroup < 1) || fiveHourScore <= 0) {
            fiveHourScore = 0;
        }

        const geminiReset = getAccountCycleReset(a, 'five_hour', 'gemini');
        const geminiMinutes = geminiReset.totalMinutes;
        // Safe buffer: either ready/unlimited, or remaining window is at least minResetMinutes
        const geminiSafeBuffer = geminiReset.isReady || geminiMinutes === 0 || geminiMinutes >= minResetMinutes;

        // ── 2. Claude Quota Calculation ──────────────────────────────────────
        const claudeTargetKeyword = targetClaudeModel ? targetClaudeModel.toLowerCase() : 'opus';
        const claudeOpusModel = a.quota?.models?.find(m => m.name.toLowerCase().includes(claudeTargetKeyword) || m.name.toLowerCase().includes('opus'))?.percentage ?? null;
        const claudeGeneralModel = findQuotaModel(a.quota?.models, 'claude')?.percentage ?? null;
        const claude5hGroup = getBucketPercentage(a.quota?.quota_groups, 'claude', '5h');
        const claudeWeeklyGroup = getBucketPercentage(a.quota?.quota_groups, 'claude', 'weekly');

        const claudeModelScore = claudeOpusModel ?? claudeGeneralModel ?? claude5hGroup ?? 0;
        let claudeScore = Math.min(
            claude5hGroup ?? claudeModelScore,
            claudeWeeklyGroup ?? 100,
            claudeModelScore
        );
        const claudeWeeklyScore = claudeWeeklyGroup ?? 0;

        // Free tier accounts have 0 Claude quota per Google Policy (Nov 2026)
        const tier = (a.quota?.subscription_tier || '').toLowerCase();
        const isFreeTier = tier.includes('free') && !tier.includes('trial') && !tier.includes('pro');

        // Disqualify Claude if Free tier, Claude weekly quota is depleted (< 1%), or effective score is 0
        if (isFreeTier || (claudeWeeklyGroup !== null && claudeWeeklyGroup < 1) || claudeScore <= 0) {
            claudeScore = 0;
        }

        const claudeReset = getAccountCycleReset(a, 'five_hour', 'claude');
        const claudeMinutes = claudeReset.totalMinutes;
        const claudeSafeBuffer = claudeReset.isReady || claudeMinutes === 0 || claudeMinutes >= minResetMinutes;

        return {
            account: a,
            fiveHourScore,
            weeklyScore,
            claudeScore,
            claudeWeeklyScore,
            geminiResetMinutes: geminiMinutes,
            geminiSafeBuffer,
            claudeResetMinutes: claudeMinutes,
            claudeSafeBuffer,
        };
    });

    // Sort according to requested category
    const sorted = [...scored].sort((a, b) => {
        if (category === 'claude') {
            // Claude sorting:
            // 1. Safe buffer (> 20m) takes priority
            if (a.claudeSafeBuffer !== b.claudeSafeBuffer) {
                return a.claudeSafeBuffer ? -1 : 1;
            }
            // 2. Highest 5h percentage
            if (b.claudeScore !== a.claudeScore) {
                return b.claudeScore - a.claudeScore;
            }
            // 3. Weekly tiebreaker
            return b.claudeWeeklyScore - a.claudeWeeklyScore;
        } else if (category === 'both') {
            // Overall combined/best comparison
            const scoreA = Math.max(a.fiveHourScore, a.claudeScore);
            const scoreB = Math.max(b.fiveHourScore, b.claudeScore);
            const safeA = a.fiveHourScore >= a.claudeScore ? a.geminiSafeBuffer : a.claudeSafeBuffer;
            const safeB = b.fiveHourScore >= b.claudeScore ? b.geminiSafeBuffer : b.claudeSafeBuffer;

            if (safeA !== safeB) return safeA ? -1 : 1;
            if (scoreB !== scoreA) return scoreB - scoreA;
            return Math.max(b.weeklyScore, b.claudeWeeklyScore) - Math.max(a.weeklyScore, a.claudeWeeklyScore);
        } else {
            // Gemini (Default):
            // 1. Safe buffer (> 20m) takes priority
            if (a.geminiSafeBuffer !== b.geminiSafeBuffer) {
                return a.geminiSafeBuffer ? -1 : 1;
            }
            // 2. Highest 5h percentage
            if (b.fiveHourScore !== a.fiveHourScore) {
                return b.fiveHourScore - a.fiveHourScore;
            }
            // 3. Weekly tiebreaker
            return b.weeklyScore - a.weeklyScore;
        }
    });

    // Filter out accounts below the minimum viable standby threshold (e.g. 15%)
    const viableCandidates = sorted.filter(c => {
        const score = category === 'claude' ? c.claudeScore : (category === 'both' ? Math.max(c.fiveHourScore, c.claudeScore) : c.fiveHourScore);
        return score >= minQuotaThreshold;
    });

    const best = viableCandidates[0] || sorted[0];
    const isClaude = category === 'claude';
    return {
        account: best ? best.account : null,
        geminiScore: best ? best.fiveHourScore : 0,
        claudeScore: best ? best.claudeScore : 0,
        weeklyScore: best ? (isClaude ? best.claudeWeeklyScore : best.weeklyScore) : 0,
        hasSafeBuffer: best ? (isClaude ? best.claudeSafeBuffer : best.geminiSafeBuffer) : true,
        remainingMinutes: best ? (isClaude ? best.claudeResetMinutes : best.geminiResetMinutes) : 0,
    };
}

/**
 * Calculates current real-time effective scores for Gemini and Claude on a given account.
 */
export function getAccountEffectiveScores(a: Account): { geminiScore: number; claudeScore: number } {
    const pro5h = findQuotaModel(a.quota?.models, 'gemini-pro')?.percentage ?? null;
    const flash5h = findQuotaModel(a.quota?.models, 'gemini-flash')?.percentage ?? null;
    const weeklyGroup = getBucketPercentage(a.quota?.quota_groups, 'gemini', 'weekly');
    const fiveHourGroup = getBucketPercentage(a.quota?.quota_groups, 'gemini', '5h');

    const modelScore = pro5h ?? flash5h ?? fiveHourGroup ?? 0;
    let fiveHourScore = Math.min(
        fiveHourGroup ?? modelScore,
        weeklyGroup ?? 100,
        modelScore
    );
    if ((weeklyGroup !== null && weeklyGroup < 1) || fiveHourScore <= 0) {
        fiveHourScore = 0;
    }

    const claudeOpusModel = a.quota?.models?.find(m => m.name.toLowerCase().includes('opus') || m.name.toLowerCase().includes('claude'))?.percentage ?? null;
    const claudeGeneralModel = findQuotaModel(a.quota?.models, 'claude')?.percentage ?? null;
    const claude5hGroup = getBucketPercentage(a.quota?.quota_groups, 'claude', '5h');
    const claudeWeeklyGroup = getBucketPercentage(a.quota?.quota_groups, 'claude', 'weekly');

    const claudeModelScore = claudeOpusModel ?? claudeGeneralModel ?? claude5hGroup ?? 0;
    let claudeScore = Math.min(
        claude5hGroup ?? claudeModelScore,
        claudeWeeklyGroup ?? 100,
        claudeModelScore
    );
    const tier = (a.quota?.subscription_tier || '').toLowerCase();
    const isFreeTier = tier.includes('free') && !tier.includes('trial') && !tier.includes('pro');

    if (isFreeTier || (claudeWeeklyGroup !== null && claudeWeeklyGroup < 1) || claudeScore <= 0) {
        claudeScore = 0;
    }

    return { geminiScore: fiveHourScore, claudeScore };
}

/**
 * Returns true if an account is healthy and eligible for IDE/slot switching.
 */
export function isAccountSelectable(account: Account): boolean {
    return (
        !account.disabled &&
        !account.proxy_disabled &&
        !account.validation_blocked &&
        !account.quota?.is_forbidden
    );
}

/**
 * Selects the best healthy account for launching an isolated IDE slot.
 * Prefers the project's last healthy account (if it has quota), then the top-ranked fleet account.
 */
export function selectBestAccountForSlot(
    accounts: Account[],
    options?: {
        preferredEmail?: string;
        activeIdeAccountId?: string | null;
        currentAccount?: Account | null;
    }
): Account | null {
    const selectable = accounts.filter(isAccountSelectable);
    if (selectable.length === 0) return null;

    if (options?.preferredEmail) {
        const preferred = selectable.find(
            (a) => a.email.toLowerCase() === options.preferredEmail!.toLowerCase()
        );
        if (preferred) {
            const { geminiScore, claudeScore } = getAccountEffectiveScores(preferred);
            if (!preferred.quota || geminiScore > 0 || claudeScore > 0) {
                return preferred;
            }
        }
    }

    const recommended = getRecommendedBestAccount(selectable, undefined, {
        category: 'both',
        minQuotaThreshold: 1,
    });
    if (recommended.account) return recommended.account;

    if (options?.activeIdeAccountId) {
        const ideAcc = selectable.find((a) => a.id === options.activeIdeAccountId);
        if (ideAcc) return ideAcc;
    }

    if (options?.currentAccount && isAccountSelectable(options.currentAccount)) {
        return options.currentAccount;
    }

    return selectable[0];
}


