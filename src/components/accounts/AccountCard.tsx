/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { useMemo, useState } from 'react';
import { Lock, Ban, Diamond, Gem, Circle, X, Check, Clock, Bot, Sparkles, Tag, BookOpen, RefreshCw, ExternalLink, Copy, QrCode, AlertTriangle, Users, LogIn } from 'lucide-react';
import { Account, ModelQuota } from '../../types/account';
import { cn } from '../../utils/cn';
import { useTranslation } from 'react-i18next';
import { useConfigStore } from '../../stores/useConfigStore';
import { QuotaItem } from './QuotaItem';
import { MODEL_CONFIG, sortModels, getModelProtectionKey, resolveQuotaModels, ensurePinnedImageSelector } from '../../config/modelConfig';
import { getValidationBlockedStatusLabel, isValidationBlockedTos } from './accountValidationStatus';
import { getLiveLimitForModel } from '../../utils/liveLimit';
import { AccountActionControls } from './AccountActionControls';
import { WeeklyCountdown } from './WeeklyCountdown';
import { useAccountStore } from '../../stores/useAccountStore';
import { getAccountExhaustionKind, getAccountFiveHourReset, isHydrogenOnlyTier, safeQuotaPercentage } from '../../utils/quota';
import { openVerificationGuide, openVerificationQrModal, openExternalUrl, extractAccountValidationUrl, isAccountTosViolation } from '../../utils/guideOpener';
import { copyToClipboard } from '../../utils/clipboard';
import { showToast } from '../common/ToastContainer';
import { useValidationUrlActions } from '../../hooks/useValidationUrlActions';

interface AccountCardProps {
    account: Account;
    selected: boolean;
    onSelect: () => void;
    isCurrent: boolean;
    isRefreshing: boolean;
    isSwitching?: boolean;
    switchingTarget?: string | null;
    onSwitch: (targetIde?: string) => void;
    onRefresh: () => void;
    onViewDevice: () => void;
    onViewDetails: () => void;
    onExport: () => void;
    onDelete: () => void;
    onToggleProxy: () => void;
    onWarmup?: () => void;
    onUpdateLabel?: (label: string) => void;
    onViewError: () => void;
    quotaWindow?: '5h' | 'weekly';
    quotaProvider?: 'gemini' | 'claude';
    isFamilyMember?: boolean;
}

// Use unified model configuration
const DEFAULT_MODELS = Object.entries(MODEL_CONFIG).map(([id, config]) => ({
    id,
    label: config.label,
    protectedKey: config.protectedKey,
    Icon: config.Icon
}));

function AccountCard({ account, selected, onSelect, isCurrent: propIsCurrent, isRefreshing, isSwitching = false, switchingTarget, onSwitch, onRefresh, onViewDetails, onExport, onDelete, onToggleProxy, onViewDevice, onWarmup, onUpdateLabel, onViewError, quotaWindow, quotaProvider = 'gemini', isFamilyMember }: AccountCardProps) {
    const { t } = useTranslation();
    const { config, showAllQuotas } = useConfigStore();
    const isTargetActiveForAccount = useAccountStore((state) => state.isTargetActiveForAccount);
    const hasAnyActiveTarget = useAccountStore((state) => state.hasAnyActiveTarget);
    const isDisabled = Boolean(account.disabled);
    const exhaustionKind = getAccountExhaustionKind(account);
    const isExhausted = exhaustionKind !== 'none';
    const validationBlockedLabel = getValidationBlockedStatusLabel(account.validation_blocked_reason, t);
    const { isActionBusy, handleCopyValidationUrl, handleOpenValidationUrl } = useValidationUrlActions();

    const isPlatformActive = isTargetActiveForAccount(account.id, 'platform');
    const isIdeActive = isTargetActiveForAccount(account.id, 'ide');
    const isCliActive = isTargetActiveForAccount(account.id, 'agy');
    const isAnyActive = hasAnyActiveTarget(account.id) || propIsCurrent;

    // Custom label editing state
    const [isEditingLabel, setIsEditingLabel] = useState(false);
    const [labelInput, setLabelInput] = useState(account.custom_label || '');

    // Use the prop directly from parent component
    const isCurrent = propIsCurrent;

    const handleSaveLabel = () => {
        if (onUpdateLabel) {
            onUpdateLabel(labelInput.trim());
        }
        setIsEditingLabel(false);
    };

    const handleCancelLabel = () => {
        setLabelInput(account.custom_label || '');
        setIsEditingLabel(false);
    };

    const handleKeyDown = (e: React.KeyboardEvent) => {
        if (e.key === 'Enter') {
            handleSaveLabel();
        } else if (e.key === 'Escape') {
            handleCancelLabel();
        }
    };

    const displayModels = useMemo(() => {
        // Build map of friendly labels and icons from DEFAULT_MODELS
        const iconMap = new Map(DEFAULT_MODELS.map(m => [m.id, m.Icon]));

        // Get all models from account (source of truth)
        const accountModels = account.quota?.models?.map(m => {
            // Note: Ensure shortLabel is mapped properly
            // DEFAULT_MODELS is derived from MODEL_CONFIG, ensure shortLabel is present
            // Extract directly from MODEL_CONFIG for type safety
            const fullConfig = MODEL_CONFIG[m.name.toLowerCase()];
            return {
                id: m.name,
                label: m.display_name || fullConfig?.shortLabel || fullConfig?.label || m.name,
                protectedKey: getModelProtectionKey(m.name) ?? fullConfig?.protectedKey ?? m.name,
                Icon: iconMap.get(m.name) || Bot,
                data: m
            };
        }) || [];

        let models: typeof accountModels;

        if (showAllQuotas) {
            models = accountModels;
        } else {
            // Filter for pinned or defaults
            const pinned = config?.pinned_quota_models?.models;
            if (pinned && pinned.length > 0) {
                const selections = resolveQuotaModels(
                    accountModels.map(m => m.data),
                    ensurePinnedImageSelector(pinned),
                );
                models = selections
                    .map(sel => sel.model ? accountModels.find(am => am.data === sel.model) : undefined)
                    .filter((m): m is typeof accountModels[number] => m !== undefined);
                // Retain pinned models without quota data (display 0%)
                for (const sel of selections) {
                    if (!sel.model) {
                        const selectorConfig = MODEL_CONFIG[sel.selectorId.toLowerCase()];
                        if (selectorConfig) {
                            models = [...models, {
                                id: sel.selectorId,
                                label: selectorConfig.shortLabel || selectorConfig.label,
                                protectedKey: selectorConfig.protectedKey,
                                Icon: selectorConfig.Icon,
                                data: { name: sel.selectorId, percentage: 0 } as ModelQuota,
                            }];
                        }
                    }
                }
            } else {
                // Default fallback: show known default models, plus we show all dynamic pinned models
                // Fallback: show built-in models and models with display_name if none pinned
                models = accountModels.filter(m => DEFAULT_MODELS.some(d => d.id === m.id) || m.data.display_name);
            }
        }

        const isHydrogenOnly = isHydrogenOnlyTier(account.quota?.subscription_tier);

        // Apply sorting and filter out legacy models
        return sortModels(models).filter(m => {
            if (isHydrogenOnly && !showAllQuotas) {
                return m.id.toLowerCase().includes('hydrogen') || m.label.toLowerCase().includes('hydrogen');
            }
            return m.id !== 'claude-sonnet-4-6-thinking' && m.id !== 'claude-sonnet-4-5-thinking' && m.id !== 'claude-opus-4-5-thinking';
        });
    }, [config, account, showAllQuotas]);

    // Parse weekly quota items (in weekly view mode)
    const weeklyItems = useMemo(() => {
        if (quotaWindow !== 'weekly') return [];
        return (account.quota?.quota_groups || []).flatMap(group => {
            return group.buckets
                .filter(b => (b.window || '').toLowerCase().includes('week') || (b.bucket_id || '').toLowerCase().includes('week'))
                .map(b => {
                    const shortGroupName = group.display_name
                        .replace(/ models?$/i, '')
                        .replace(/Claude and GPT/i, 'Claude/GPT');
                    const weeklySuffix = t('accounts.quota_window_weekly_short', 'Weekly');
                    return {
                        id: `${group.display_name}-${b.bucket_id}`,
                        label: b.display_name ? `${shortGroupName} (${b.display_name})` : `${shortGroupName} (${weeklySuffix})`,
                        percentage: safeQuotaPercentage(b.remaining_fraction),
                        resetTime: b.reset_time,
                        Icon: shortGroupName.toLowerCase().includes('claude') ? Sparkles : Bot,
                    };
                });
        });
    }, [quotaWindow, account.quota?.quota_groups, t]);

    // Parse 5-hour quota items (in 5h view mode)
    const fiveHourItems = useMemo(() => {
        if (quotaWindow !== '5h') return [];
        return (account.quota?.quota_groups || []).flatMap(group => {
            return group.buckets
                .filter(b => {
                    const win = (b.window || '').toLowerCase();
                    const id = (b.bucket_id || '').toLowerCase();
                    return win.includes('5h') || id.includes('5h') || win.includes('hour') || id.includes('hour');
                })
                .map(b => {
                    const shortGroupName = group.display_name
                        .replace(/ models?$/i, '')
                        .replace(/Claude and GPT/i, 'Claude/GPT');
                    return {
                        id: `${group.display_name}-${b.bucket_id}`,
                        label: b.display_name ? `${shortGroupName} (${b.display_name})` : `${shortGroupName} (5H)`,
                        percentage: safeQuotaPercentage(b.remaining_fraction),
                        resetTime: b.reset_time,
                        Icon: shortGroupName.toLowerCase().includes('claude') ? Sparkles : Bot,
                    };
                });
        });
    }, [quotaWindow, account.quota?.quota_groups]);

    // 5-hour countdown calculation
    const fiveHourResetInfo = useMemo(() => {
        if (quotaWindow !== '5h') return null;
        const cycle = getAccountFiveHourReset(account, quotaProvider);
        return {
            isAvailable: cycle.isAvailable !== false,
            isReady: cycle.isReady,
            isWarmed: cycle.isWarmed,
            hours: cycle.hoursInDay,
            minutes: cycle.minutesInHour,
            resetTime: cycle.resetTime
        };
    }, [quotaWindow, account, quotaProvider]);


    const isModelProtected = (key?: string) => {
        if (!key) return false;
        return account.protected_models?.includes(key);
    };

    return (
        <div className={cn(
            "flex flex-col p-3 rounded-xl border transition-all hover:shadow-md",
            account.validation_blocked
                ? "bg-amber-500/[0.04] dark:bg-amber-950/20 border-amber-500/50 dark:border-amber-600/50 ring-1 ring-amber-500/30 shadow-sm shadow-amber-500/5"
                : isAnyActive
                    ? "bg-[rgba(var(--color-accent-rgb),0.04)] border-[var(--color-badge-border)] ring-1 ring-[rgba(var(--color-accent-rgb),0.2)]"
                    : "bg-white dark:bg-base-100 border-gray-200 dark:border-base-300",
            (isRefreshing || isDisabled) && "opacity-70",
            (isDisabled || account.proxy_disabled || exhaustionKind === 'full')
                ? "opacity-60 grayscale bg-slate-50/70 dark:bg-slate-900/40 border-slate-200 dark:border-slate-800 hover:opacity-85 transition-opacity"
                : exhaustionKind === 'five_hour' && !account.validation_blocked
                    ? "bg-amber-500/[0.03] dark:bg-amber-950/15 border-amber-400/40 dark:border-amber-600/35"
                    : ""
        )}>

            {/* Header: Checkbox + Email + Badges */}
            <div className="flex-none flex items-start gap-3 mb-2">
                <input
                    type="checkbox"
                    className="mt-1 checkbox checkbox-xs rounded border-2 border-gray-400 dark:border-gray-500 checked:border-blue-600 checked:bg-blue-600 [--chkbg:theme(colors.blue.600)] [--chkfg:white]"
                    checked={selected}
                    onChange={() => onSelect()}
                    onClick={(e) => e.stopPropagation()}
                />
                <div className="flex-1 min-w-0 flex flex-col gap-1.5">
                    <h3 className={cn(
                        "font-semibold text-sm truncate w-full",
                        isAnyActive ? "text-[var(--color-accent)] font-bold" : "text-gray-900 dark:text-base-content"
                    )} title={account.email}>
                        {account.email}
                    </h3>
                    <div className="flex items-center justify-between w-full gap-2">
                        <div className="flex items-center gap-1.5 flex-wrap">
                            {isFamilyMember && (
                                <span
                                    className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md text-[9px] font-extrabold border select-none"
                                    style={{
                                        backgroundColor: 'var(--color-badge-bg)',
                                        color: 'var(--color-badge-text)',
                                        borderColor: 'var(--color-badge-border)',
                                    }}
                                    title={t('accounts.family_group_desc', 'Accounts sharing the same pooled family quota')}
                                >
                                    <Users className="w-2.5 h-2.5" style={{ color: 'var(--color-accent)' }} />
                                    {t('accounts.family_badge', 'Family')}
                                </span>
                            )}
                            {isPlatformActive && (
                                <span 
                                    className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md text-[9px] font-extrabold border"
                                    style={{
                                        backgroundColor: 'var(--color-badge-bg)',
                                        color: 'var(--color-badge-text)',
                                        borderColor: 'var(--color-badge-border)',
                                    }}
                                    title={t('accounts.card.active_in_antigravity_platform', "Active in Antigravity Platform")}
                                >
                                    <span className="relative flex h-1.5 w-1.5">
                                        <span className="animate-ping absolute inline-flex h-full w-full rounded-full opacity-75" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                                        <span className="relative inline-flex rounded-full h-1.5 w-1.5" style={{ backgroundColor: 'var(--color-accent)', boxShadow: '0 0 5px var(--color-accent)' }}></span>
                                    </span>
                                    {t('accounts.card.platform', "Platform")}
                                </span>
                            )}
                            {isIdeActive && (
                                <span 
                                    className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-sky-500/15 dark:bg-sky-500/20 text-sky-600 dark:text-sky-400 text-[9px] font-extrabold border border-sky-500/30"
                                    title={t('accounts.card.active_in_antigravity_ide', "Active in Antigravity IDE")}
                                >
                                    <span className="relative flex h-1.5 w-1.5">
                                        <span className="animate-ping absolute inline-flex h-full w-full rounded-full bg-sky-400 opacity-75"></span>
                                        <span className="relative inline-flex rounded-full h-1.5 w-1.5 bg-sky-500 shadow-[0_0_5px_#0284c7]"></span>
                                    </span>
                                    IDE
                                </span>
                            )}
                            {isCliActive && (
                                <span 
                                    className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-indigo-500/15 dark:bg-indigo-500/20 text-indigo-600 dark:text-indigo-400 text-[9px] font-extrabold border border-indigo-500/30"
                                    title={t('accounts.card.active_in_antigravity_cli', "Active in Antigravity CLI")}
                                >
                                    <span className="relative flex h-1.5 w-1.5">
                                        <span className="animate-ping absolute inline-flex h-full w-full rounded-full bg-indigo-400 opacity-75"></span>
                                        <span className="relative inline-flex rounded-full h-1.5 w-1.5 bg-indigo-500 shadow-[0_0_5px_#6366f1]"></span>
                                    </span>
                                    CLI
                                </span>
                            )}
                            {!isPlatformActive && !isIdeActive && !isCliActive && isCurrent && (
                                <span
                                    className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[9px] font-extrabold shadow-xs border select-none tracking-wide"
                                    style={{
                                        backgroundColor: 'var(--color-badge-bg)',
                                        color: 'var(--color-badge-text)',
                                        borderColor: 'var(--color-badge-border)',
                                    }}
                                    title={t('accounts.current', 'Current')}
                                >
                                    <span className="relative flex h-1.5 w-1.5">
                                        <span className="animate-ping absolute inline-flex h-full w-full rounded-full opacity-75" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                                        <span className="relative inline-flex rounded-full h-1.5 w-1.5" style={{ backgroundColor: 'var(--color-accent)', boxShadow: '0 0 5px var(--color-accent)' }}></span>
                                    </span>
                                    {t('accounts.current', 'Current')}
                                </span>
                            )}
                            {isDisabled && (
                                <span
                                    className="px-1.5 py-0.5 rounded-md bg-rose-100 dark:bg-rose-900/40 text-rose-700 dark:text-rose-300 text-[9px] font-bold flex items-center gap-1 shadow-sm border border-rose-200/50"
                                >
                                    <Ban className="w-2.5 h-2.5" />
                                    {t('accounts.disabled').toUpperCase()}
                                </span>
                            )}
                            {account.proxy_disabled && (
                                <span
                                    className="px-1.5 py-0.5 rounded-md bg-orange-100 dark:bg-orange-900/40 text-orange-700 dark:text-orange-300 text-[9px] font-bold flex items-center gap-1 shadow-sm border border-orange-200/50"
                                >
                                    <Ban className="w-2.5 h-2.5" />
                                    {t('accounts.proxy_disabled').toUpperCase()}
                                </span>
                            )}
                            {account.quota?.is_forbidden && (
                                <button
                                    type="button"
                                    onClick={(e) => { e.stopPropagation(); onViewError(); }}
                                    className="px-1.5 py-0.5 rounded-md bg-red-100 hover:bg-red-200 dark:bg-red-900/40 dark:hover:bg-red-900/70 text-red-600 dark:text-red-400 text-[9px] font-bold flex items-center gap-1 shadow-sm border border-red-200/50 cursor-pointer transition-colors"
                                    title={t('accounts.click_to_view_error', 'Click to view error details')}
                                >
                                    <Lock className="w-2.5 h-2.5" />
                                    <span className="underline decoration-dotted underline-offset-1">{t('accounts.forbidden').toUpperCase()}</span>
                                </button>
                            )}
                            {account.validation_blocked && (
                                <button
                                    type="button"
                                    onClick={(e) => { e.stopPropagation(); onViewError(); }}
                                    className={cn(
                                        "px-1.5 py-0.5 rounded-md text-[9px] font-bold flex items-center gap-1 shadow-sm border cursor-pointer transition-colors",
                                        isValidationBlockedTos(account.validation_blocked_reason)
                                            ? "bg-red-100 hover:bg-red-200 dark:bg-red-900/50 dark:hover:bg-red-900/80 text-red-600 dark:text-red-400 border-red-200/50"
                                            : "bg-amber-100 hover:bg-amber-200 dark:bg-amber-900/40 dark:hover:bg-amber-900/70 text-amber-700 dark:text-amber-400 border-amber-200/50"
                                    )}
                                    title={t('accounts.click_to_view_error', 'Click to view verification details and link')}
                                >
                                    {isValidationBlockedTos(account.validation_blocked_reason) ? (
                                        <AlertTriangle className="w-2.5 h-2.5" />
                                    ) : (
                                        <Clock className="w-2.5 h-2.5" />
                                    )}
                                    <span className="underline decoration-dotted underline-offset-1">{validationBlockedLabel.toUpperCase()}</span>
                                </button>
                            )}
                            {account.needs_reauth && (
                                <button
                                    type="button"
                                    onClick={(e) => {
                                        e.stopPropagation();
                                        window.dispatchEvent(new CustomEvent('shield:open-reauth-modal', { detail: { email: account.email } }));
                                    }}
                                    className="px-1.5 py-0.5 rounded-md text-[9px] font-bold flex items-center gap-1 shadow-sm border cursor-pointer transition-colors animate-pulse hover:animate-none motion-reduce:animate-none"
                                    style={{
                                        backgroundColor: 'var(--color-badge-bg)',
                                        borderColor: 'var(--color-badge-border)',
                                        color: 'var(--color-accent)',
                                        boxShadow: '0 0 8px var(--color-accent-glow)',
                                    }}
                                    title={t('accounts.needs_reauth_tooltip', 'Missing auth/aicode scope required by Antigravity v2.40+. Click to re-login (open in browser or copy URL).')}
                                >
                                    <LogIn className="w-2.5 h-2.5" />
                                    <span className="underline decoration-dotted underline-offset-1">{t('accounts.relogin_badge', 'RE-LOGIN').toUpperCase()}</span>
                                </button>
                            )}
                            {isExhausted && (
                                <span
                                    className={cn(
                                        "px-1.5 py-0.5 rounded-md text-[9px] font-bold flex items-center gap-1 shadow-sm border",
                                        exhaustionKind === 'five_hour'
                                            ? "bg-amber-500/15 text-amber-700 dark:text-amber-300 border-amber-500/30"
                                            : "bg-slate-200/90 dark:bg-slate-800 text-slate-600 dark:text-slate-400 border-slate-300/60 dark:border-slate-700/60"
                                    )}
                                    title={exhaustionKind === 'five_hour'
                                        ? t('dashboard.velocity_gauge.session_exhausted_title', '5-Hour Session Quota Exhausted (0% Remaining)')
                                        : t('accounts.exhausted_tooltip', 'Weekly and 5-hour quotas are exhausted. Waiting for cycle reset.')}
                                >
                                    <Clock className={cn("w-2.5 h-2.5", exhaustionKind === 'five_hour' ? "text-amber-600 dark:text-amber-400" : "text-slate-500")} />
                                    {(exhaustionKind === 'five_hour'
                                        ? t('dashboard.velocity_gauge.session_exhausted_badge', '⏳ 5H Quota Exhausted (0%)').replace(/^⏳\s*/, '')
                                        : t('accounts.exhausted', 'Quota Exhausted')).toUpperCase()}
                                </span>
                            )}
                            {/* Subscription tier badge */}
                            {account.quota?.subscription_tier && (() => {
                                const tier = account.quota.subscription_tier.toLowerCase();
                                if (tier.includes('restricted') || tier.includes('3501')) {
                                    return (
                                        <span className="flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-amber-500/15 text-amber-600 dark:text-amber-400 border border-amber-500/30 text-[9px] font-bold shadow-sm" title={account.quota.subscription_tier}>
                                            <AlertTriangle className="w-2.5 h-2.5" />
                                            {t('accounts.tier.region_blocked', 'REGION BLOCKED')}
                                        </span>
                                    );
                                } else if (tier.includes('ultra')) {
                                    return (
                                        <span className="flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-gradient-to-r from-purple-600 to-pink-600 text-white text-[9px] font-bold shadow-sm" title={t('accounts.card.google_ai_ultra_tier', "Google AI Ultra Tier")}>
                                            <Gem className="w-2.5 h-2.5 fill-current" />
                                            ULTRA
                                        </span>
                                    );
                                } else if (tier.includes('trial')) {
                                    return (
                                        <span className="flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-amber-500/10 text-amber-600 dark:text-amber-400 border border-amber-500/30 text-[9px] font-bold shadow-sm" title={t('accounts.card.google_ai_pro_long_promotional', "Google AI Pro (Long Promotional Trial)")}>
                                            <Diamond className="w-2.5 h-2.5" />
                                            PRO
                                            <span className="inline-flex items-center gap-0.5 px-1 py-0.2 rounded bg-amber-400 text-amber-950 text-[8px] font-black tracking-wider uppercase ml-0.5 shadow-2xs">
                                                <svg className="w-2 h-2 fill-current" viewBox="0 0 24 24"><path d="M12 2l2.4 7.4h7.6l-6.2 4.5 2.4 7.4-6.2-4.5-6.2 4.5 2.4-7.4-6.2-4.5h7.6z"/></svg>
                                                {t('accounts.card.trial', "trial")}
                                            </span>
                                        </span>
                                    );
                                } else if (tier.includes('pro')) {
                                    return (
                                        <span className="flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-gradient-to-r from-blue-600 to-indigo-600 text-white text-[9px] font-bold shadow-sm" title={t('accounts.card.google_ai_pro', "Google AI Pro")}>
                                            <Diamond className="w-2.5 h-2.5 fill-current" />
                                            PRO
                                        </span>
                                    );
                                } else {
                                    return (
                                        <span className="flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-gray-100 dark:bg-white/10 text-gray-500 dark:text-gray-400 text-[9px] font-bold shadow-sm border border-gray-200 dark:border-white/10" title={t('accounts.card.google_ai_free', "Google AI Free")}>
                                            <Circle className="w-2.5 h-2.5" />
                                            FREE
                                        </span>
                                    );
                                }
                            })()}
                            {/* Custom label */}
                            {account.custom_label && (
                                <span className="flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-orange-100 dark:bg-orange-900/40 text-orange-700 dark:text-orange-300 text-[9px] font-bold shadow-sm border border-orange-200/50 dark:border-orange-800/50">
                                    <Tag className="w-2.5 h-2.5" />
                                    {account.custom_label}
                                </span>
                            )}
                        </div>
                        <span className="text-[10px] text-gray-400 dark:text-gray-500 font-mono shrink-0 whitespace-nowrap">
                            {new Date(account.last_used * 1000).toLocaleString([], { year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit' })}
                        </span>
                    </div>
                </div>
            </div>


            {/* Quota display */}
            <div className="flex-1 px-2 mb-2 overflow-y-auto scrollbar-none">
                {(() => {
                    const isTos = isAccountTosViolation(account);
                    const validationUrl = extractAccountValidationUrl(account);
                    const hasValidationUrl = Boolean(validationUrl);

                    if (isTos) {
                        return (
                            <div className="flex flex-col items-center justify-center gap-2.5 h-full py-4 px-2 text-center bg-red-500/10 dark:bg-red-900/15 border border-red-500/25 rounded-xl animate-fadeIn">
                                <div className="flex items-center gap-1.5 text-red-600 dark:text-red-400">
                                    <AlertTriangle className="w-4 h-4" />
                                    <span className="text-xs font-bold text-red-800 dark:text-red-300">
                                        {t('accounts.tos_violation_title', 'Suspended: Google Terms of Service')}
                                    </span>
                                </div>
                                <div className="flex flex-wrap items-center justify-center gap-1.5">
                                    {hasValidationUrl ? (
                                        <>
                                            <button
                                                type="button"
                                                onClick={(e) => {
                                                    e.stopPropagation();
                                                    openExternalUrl(validationUrl!);
                                                }}
                                                className="inline-flex items-center gap-1 px-2.5 py-1 text-xs font-bold bg-red-600 hover:bg-red-700 text-white rounded-lg shadow-sm shadow-red-500/20 transition-all duration-200 active:scale-95 cursor-pointer"
                                                title={t('accounts.submit_appeal_tooltip', 'Open Google official appeal form in browser')}
                                            >
                                                <ExternalLink className="w-3.5 h-3.5" />
                                                <span>{t('accounts.submit_appeal_btn', 'Submit Appeal')}</span>
                                            </button>
                                            <button
                                                type="button"
                                                onClick={(e) => {
                                                    e.stopPropagation();
                                                    copyToClipboard(validationUrl!);
                                                    showToast(t('accounts.appeal_url_copied', 'Appeal link copied to clipboard'), 'success');
                                                }}
                                                className="p-1 text-gray-500 hover:text-gray-700 dark:text-gray-400 dark:hover:text-gray-200 hover:bg-red-500/20 rounded-lg transition-colors cursor-pointer"
                                                title={t('accounts.copy_appeal_url', 'Copy Appeal Link')}
                                            >
                                                <Copy className="w-3.5 h-3.5" />
                                            </button>
                                        </>
                                    ) : null}
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            if (onRefresh) onRefresh();
                                        }}
                                        className="inline-flex items-center gap-1.5 px-3 py-1.5 text-xs font-bold text-red-700 dark:text-red-300 hover:bg-red-500/20 rounded-lg border border-red-500/40 transition-all duration-200 active:scale-95 cursor-pointer"
                                        title={t('accounts.recheck_tooltip', 'Clear block status and re-check account quota')}
                                    >
                                        <RefreshCw className={cn("w-3.5 h-3.5", isRefreshing && "animate-spin")} />
                                        <span>{t('accounts.recheck_btn', 'Re-check')}</span>
                                    </button>
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            onViewError();
                                        }}
                                        className="inline-flex items-center gap-1.5 px-2.5 py-1.5 text-xs font-semibold text-blue-600 dark:text-blue-400 hover:text-blue-700 hover:underline cursor-pointer"
                                        title={t('accounts.view_error_details_tooltip', 'View full error details')}
                                    >
                                        <span>{t('accounts.view_error', 'View Error')}</span>
                                    </button>
                                </div>
                            </div>
                        );
                    }

                    if (account.validation_blocked) {
                        return (
                            <div className="flex flex-col items-center justify-center gap-2.5 h-full py-4 px-2 text-center bg-amber-500/10 dark:bg-amber-900/15 border border-amber-500/25 rounded-xl animate-fadeIn">
                                <div className="flex items-center gap-1.5 text-amber-600 dark:text-amber-400">
                                    <Clock className="w-4 h-4" />
                                    <span className="text-xs font-bold text-amber-800 dark:text-amber-300">
                                        {hasValidationUrl
                                            ? t('accounts.browser_verification_msg', 'Browser verification available')
                                            : t('accounts.verification_required_table_msg', 'Verification required — see guide')}
                                    </span>
                                </div>
                                <div className="flex flex-wrap items-center justify-center gap-1.5">
                                    {hasValidationUrl ? (
                                        <>
                                            <button
                                                type="button"
                                                disabled={isActionBusy(account.id, 'open')}
                                                onClick={(e) => {
                                                    e.stopPropagation();
                                                    void handleOpenValidationUrl(account, validationUrl);
                                                }}
                                                className="inline-flex items-center gap-1 px-2.5 py-1 text-xs font-bold bg-blue-600 hover:bg-blue-700 disabled:opacity-60 text-white rounded-lg shadow-sm shadow-blue-500/20 transition-all duration-200 active:scale-95 cursor-pointer"
                                                title={t('accounts.verify_in_browser_tooltip', 'Open Google verification session in browser')}
                                            >
                                                {isActionBusy(account.id, 'open') ? (
                                                    <RefreshCw className="w-3.5 h-3.5 animate-spin" />
                                                ) : (
                                                    <ExternalLink className="w-3.5 h-3.5" />
                                                )}
                                                <span>{t('accounts.verify_in_browser_btn', 'Verify in Browser')}</span>
                                            </button>
                                            <button
                                                type="button"
                                                onClick={(e) => {
                                                    e.stopPropagation();
                                                    openVerificationQrModal(account.email, validationUrl!, account.id);
                                                }}
                                                className="inline-flex items-center gap-1 px-2 py-1 text-xs font-bold bg-blue-50 hover:bg-blue-100 dark:bg-blue-900/30 dark:hover:bg-blue-900/50 text-blue-700 dark:text-blue-300 rounded-lg border border-blue-300/60 dark:border-blue-700/60 transition-all duration-200 active:scale-95 cursor-pointer"
                                                title={t('accounts.scan_with_phone_tooltip', 'Show QR code to scan with another mobile phone')}
                                            >
                                                <QrCode className="w-3.5 h-3.5" />
                                                <span>{t('accounts.scan_qr_btn', 'Scan with Phone')}</span>
                                            </button>
                                            <button
                                                type="button"
                                                disabled={isActionBusy(account.id, 'copy')}
                                                onClick={(e) => {
                                                    e.stopPropagation();
                                                    void handleCopyValidationUrl(account, validationUrl);
                                                }}
                                                className="p-1 text-gray-500 hover:text-gray-700 dark:text-gray-400 dark:hover:text-gray-200 hover:bg-amber-500/20 disabled:opacity-60 rounded-lg transition-colors cursor-pointer"
                                                title={t('accounts.copy_validation_url', 'Copy Verification Link')}
                                            >
                                                {isActionBusy(account.id, 'copy') ? (
                                                    <RefreshCw className="w-3.5 h-3.5 animate-spin" />
                                                ) : (
                                                    <Copy className="w-3.5 h-3.5" />
                                                )}
                                            </button>
                                        </>
                                    ) : null}
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            openVerificationGuide();
                                        }}
                                        className="inline-flex items-center gap-1 px-2.5 py-1 text-xs font-bold bg-amber-500/20 hover:bg-amber-500/30 text-amber-800 dark:text-amber-300 rounded-lg border border-amber-500/40 transition-all duration-200 active:scale-95 cursor-pointer"
                                        title={t('accounts.verification_method_2_title', 'Method 2: Google Cloud Shell SMS Verification Guide')}
                                    >
                                        <BookOpen className="w-3.5 h-3.5" />
                                        <span>{t('accounts.open_guide_btn', 'View Guide')}</span>
                                    </button>
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            if (onRefresh) onRefresh();
                                        }}
                                        className="inline-flex items-center gap-1.5 px-3 py-1.5 text-xs font-bold text-amber-700 dark:text-amber-300 hover:bg-amber-500/20 rounded-lg border border-amber-500/40 transition-all duration-200 active:scale-95 cursor-pointer"
                                        title={t('accounts.recheck_tooltip', 'Clear block status and re-check account quota')}
                                    >
                                        <RefreshCw className={cn("w-3.5 h-3.5", isRefreshing && "animate-spin")} />
                                        <span>{t('accounts.recheck_btn', 'Re-check')}</span>
                                    </button>
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            onViewError();
                                        }}
                                        className="inline-flex items-center gap-1.5 px-2.5 py-1.5 text-xs font-semibold text-blue-600 dark:text-blue-400 hover:text-blue-700 hover:underline cursor-pointer"
                                        title={t('accounts.view_error_details_tooltip', 'View full error details')}
                                    >
                                        <span>{t('accounts.view_error', 'View Error')}</span>
                                    </button>
                                </div>
                            </div>
                        );
                    }

                    return null;
                })() || (isDisabled || account.quota?.is_forbidden || account.proxy_disabled ? (
                    <div className="flex flex-wrap items-center justify-center gap-x-3 gap-y-1 h-full py-4 text-center">
                        <div className="flex items-center gap-1.5 text-red-600 dark:text-red-400">
                            {isDisabled || account.proxy_disabled ? <Ban className="w-4 h-4" /> : <Lock className="w-4 h-4" />}
                            <span className="text-[11px] font-bold">
                                {isDisabled ? t('accounts.status.disabled') : account.proxy_disabled ? t('accounts.status.proxy_disabled') : t('accounts.forbidden_msg')}
                            </span>
                        </div>
                        <div className="w-px h-3 hidden sm:block bg-red-200 dark:bg-red-800/50" />
                        <button
                            onClick={(e) => { e.stopPropagation(); onViewError(); }}
                            className="text-[10px] text-blue-600 dark:text-blue-400 hover:underline font-medium"
                        >
                            {t('accounts.view_error')}
                        </button>
                    </div>
                ) : (
                    <div className="grid grid-cols-1 gap-2 content-start">
                        {quotaWindow === '5h' && fiveHourItems.length > 0 ? (
                            fiveHourItems.map((item) => (
                                <QuotaItem
                                    key={item.id}
                                    label={item.label}
                                    percentage={item.percentage}
                                    resetTime={item.resetTime}
                                    Icon={item.Icon}
                                />
                            ))
                        ) : quotaWindow === 'weekly' && weeklyItems.length > 0 ? (
                            weeklyItems.map((item) => (
                                <QuotaItem
                                    key={item.id}
                                    label={item.label}
                                    percentage={item.percentage}
                                    resetTime={item.resetTime}
                                    Icon={item.Icon}
                                />
                            ))
                        ) : (
                            displayModels.map((model) => (
                                <QuotaItem
                                    key={model.id}
                                    label={model.label}
                                    percentage={model.data?.percentage || 0}
                                    resetTime={model.data?.reset_time}
                                    isProtected={isModelProtected(model.protectedKey)}
                                    liveLimit={getLiveLimitForModel(account, model.id, model.protectedKey)}
                                    Icon={model.Icon}
                                />
                            ))
                        )}
                    </div>
                ))}
            </div>

            {/* Quota reset countdown: 5H rolling reset or weekly reset ladder */}
            <div className="px-2 pb-2">
                {account.validation_blocked ? (
                    <div className="flex items-center justify-center p-2 rounded-xl bg-amber-500/10 border border-amber-500/20 text-amber-600/80 dark:text-amber-400/80 text-xs font-mono font-bold">
                        —
                    </div>
                ) : quotaWindow === '5h' ? (
                    !fiveHourResetInfo?.isAvailable ? (
                        <div className="flex items-center justify-between p-2 rounded-xl bg-slate-50/70 dark:bg-slate-800/50 border border-slate-200/60 dark:border-slate-700/60 text-slate-400 dark:text-slate-500 text-xs">
                            <div className="flex items-center gap-1.5">
                                <Sparkles className="w-3.5 h-3.5 opacity-40 text-indigo-400" />
                                <span className="font-medium text-[11px] capitalize">{quotaProvider} 5H</span>
                            </div>
                            <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-slate-100 dark:bg-slate-700/50">
                                {t('accounts.card.n_a_free', "N/A (Free)")}
                            </span>
                        </div>
                    ) : (
                        <div className="flex items-center justify-between p-2 rounded-xl bg-slate-50/70 dark:bg-slate-800/50 border border-slate-200/60 dark:border-slate-700/60 text-slate-700 dark:text-slate-200 text-xs">
                            <div className="flex items-center gap-1.5">
                                {fiveHourResetInfo?.isWarmed ? (
                                    <Clock className="w-3.5 h-3.5 text-amber-500 shrink-0" />
                                ) : fiveHourResetInfo?.isReady ? (
                                    <Check className="w-3.5 h-3.5 text-emerald-500 shrink-0" strokeWidth={2.5} />
                                ) : (
                                    <Clock className="w-3.5 h-3.5 text-cyan-500 shrink-0" />
                                )}
                                <span className={cn(
                                    "font-mono font-bold",
                                    fiveHourResetInfo?.isWarmed
                                        ? "text-amber-600 dark:text-amber-400"
                                        : fiveHourResetInfo?.isReady
                                            ? "text-emerald-600 dark:text-emerald-400"
                                            : "text-cyan-600 dark:text-cyan-400"
                                )}>
                                    {fiveHourResetInfo?.isWarmed
                                        ? `${fiveHourResetInfo?.hours || 0}h ${fiveHourResetInfo?.minutes || 0}m`
                                        : fiveHourResetInfo?.isReady
                                            ? t('common.ready', 'Ready')
                                            : `${fiveHourResetInfo?.hours || 0}h ${fiveHourResetInfo?.minutes || 0}m`}
                                </span>
                                <span className="text-[10px] text-slate-400 dark:text-slate-500">
                                    {t('accounts.quota_5h', '5-Hour Rolling')}
                                </span>
                            </div>
                            <span className={cn(
                                "text-[10px] font-bold px-1.5 py-0.5 rounded font-mono",
                                fiveHourResetInfo?.isWarmed
                                    ? "bg-amber-500/10 text-amber-600 dark:text-amber-400"
                                    : fiveHourResetInfo?.isReady
                                        ? "bg-emerald-500/10 text-emerald-600 dark:text-emerald-400"
                                        : "bg-cyan-500/10 text-cyan-600 dark:text-cyan-400"
                            )}>
                                {fiveHourResetInfo?.isWarmed
                                    ? t('accounts.warmed', 'Ready (5H)')
                                    : fiveHourResetInfo?.isReady
                                        ? t('common.ready', 'Ready')
                                        : t('accounts.rolling_5h', '5H Rolling')}
                            </span>
                        </div>
                    )
                ) : (
                    <WeeklyCountdown account={account} provider={quotaProvider} layout="card" />
                )}
            </div>

            {/* Footer: Actions Only */}
            <div className="flex-none flex items-center justify-center pt-2 pb-1 border-t border-gray-100 dark:border-base-200">
                {/* Label editing popover dialog */}
                {isEditingLabel && (
                    <div className="absolute inset-0 bg-white/95 dark:bg-base-100/95 rounded-xl z-10 flex items-center justify-center p-4">
                        <div className="flex items-center gap-2 w-full max-w-xs">
                            <input
                                type="text"
                                className="flex-1 px-2 py-1 text-sm border border-orange-300 dark:border-orange-700 rounded-md focus:outline-none focus:ring-2 focus:ring-orange-500 bg-white dark:bg-base-200"
                                placeholder={t('accounts.custom_label_placeholder', 'Enter custom label')}
                                value={labelInput}
                                onChange={(e) => setLabelInput(e.target.value)}
                                onKeyDown={handleKeyDown}
                                autoFocus
                                maxLength={15}
                            />
                            <button
                                className="p-1.5 text-green-600 hover:bg-green-50 dark:hover:bg-green-900/30 rounded-lg transition-all"
                                onClick={handleSaveLabel}
                                title={t('common.save', 'Save')}
                            >
                                <Check className="w-4 h-4" />
                            </button>
                            <button
                                className="p-1.5 text-gray-400 hover:text-red-600 hover:bg-red-50 dark:hover:bg-red-900/30 rounded-lg transition-all"
                                onClick={handleCancelLabel}
                                title={t('common.cancel', 'Cancel')}
                            >
                                <X className="w-4 h-4" />
                            </button>
                        </div>
                    </div>
                )}
                <AccountActionControls
                    account={account}
                    isCurrent={isCurrent}
                    isRefreshing={isRefreshing}
                    isSwitching={isSwitching}
                    switchingTarget={switchingTarget}
                    isDisabled={isDisabled}
                    isExhausted={isExhausted}
                    onSwitch={onSwitch}
                    onRefresh={onRefresh}
                    onViewDevice={onViewDevice}
                    onViewDetails={onViewDetails}
                    onExport={onExport}
                    onDelete={onDelete}
                    onToggleProxy={onToggleProxy}
                    onWarmup={onWarmup}
                    onEditLabel={onUpdateLabel ? () => setIsEditingLabel(true) : undefined}
                    layout="card"
                />
            </div>
        </div >
    );
}

export default AccountCard;
