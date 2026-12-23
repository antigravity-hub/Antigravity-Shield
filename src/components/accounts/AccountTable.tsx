/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
/**
 * Account Table Component
 * Supports drag-and-drop reordering of accounts
 */
import { useMemo, useState, Fragment } from 'react';
import {
    DndContext,
    closestCenter,
    KeyboardSensor,
    PointerSensor,
    useSensor,
    useSensors,
    DragEndEvent,
    DragStartEvent,
    DragOverlay,
} from '@dnd-kit/core';
import {
    arrayMove,
    SortableContext,
    sortableKeyboardCoordinates,
    useSortable,
    verticalListSortingStrategy,
} from '@dnd-kit/sortable';
import { CSS } from '@dnd-kit/utilities';
import {
    GripVertical,
    Lock,
    Ban,
    Diamond,
    Gem,
    Circle,
    X,
    Check,
    Clock,
    Bot,
    Tag,
    BookOpen,
    RefreshCw,
    ExternalLink,
    Copy,
    QrCode,
    AlertTriangle,
    Users,
    LogIn,
} from 'lucide-react';
import type { Account, ModelQuota } from '../../types/account';
import { useTranslation } from 'react-i18next';
import { useConfigStore } from '../../stores/useConfigStore';
import { useAccountStore } from '../../stores/useAccountStore';
import { QuotaItem } from './QuotaItem';
import { WeeklyCountdown } from './WeeklyCountdown';
import { MODEL_CONFIG, sortModels, getModelProtectionKey, resolveQuotaModels, ensurePinnedImageSelector, getModelShortDisplayName } from '../../config/modelConfig';
import { categorizeModel } from '../../utils/modelCategory';
import { getAccountExhaustionKind, getAccountFiveHourReset, isHydrogenOnlyTier } from '../../utils/quota';
import { clusterAccountsByFamily, FamilyGroup } from '../../utils/familyGroup';
import { cn } from '../../utils/cn';
import { getValidationBlockedStatusLabel, isValidationBlockedTos } from './accountValidationStatus';
import { getLiveLimitForModel } from '../../utils/liveLimit';
import { AccountActionControls } from './AccountActionControls';
import HelpTooltip from '../common/HelpTooltip';
import { openVerificationGuide, openVerificationQrModal, openExternalUrl, extractAccountValidationUrl, isAccountTosViolation } from '../../utils/guideOpener';
import { copyToClipboard } from '../../utils/clipboard';
import { showToast } from '../common/ToastContainer';
import { useValidationUrlActions } from '../../hooks/useValidationUrlActions';


// ============================================================================
// Type definitions
// ============================================================================

interface AccountTableProps {
    accounts: Account[];
    selectedIds: Set<string>;
    refreshingIds: Set<string>;
    onToggleSelect: (id: string) => void;
    onToggleAll: () => void;
    currentAccountId: string | null;
    switchingAccountId: string | null;
    switchingTarget?: string | null;
    onSwitch: (accountId: string, targetIde?: string) => void;
    onRefresh: (accountId: string) => void;
    onViewDevice: (accountId: string) => void;
    onViewDetails: (accountId: string) => void;
    onExport: (accountId: string) => void;
    onDelete: (accountId: string) => void;
    onToggleProxy: (accountId: string) => void;
    onWarmup?: (accountId: string) => void;
    onUpdateLabel?: (accountId: string, label: string) => void;
    /** Drag-sort callback invoked when user finishes dragging */
    onReorder?: (accountIds: string[]) => void;
    onViewError: (accountId: string) => void;
    quotaWindow?: '5h' | 'weekly';
    quotaProvider?: 'gemini' | 'claude';
    showLastUsed?: boolean;
    autoSort?: boolean;
    accountFamilyMap?: Map<string, FamilyGroup>;
}

interface SortableRowProps {
    account: Account;
    selected: boolean;
    isRefreshing: boolean;
    isCurrent: boolean;
    isSwitching: boolean;
    switchingTarget?: string | null;
    isDragging?: boolean;
    onSelect: () => void;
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
    showLastUsed?: boolean;
    columnOrder: string[];
    columnWidths?: Record<string, number>;
    autoSort?: boolean;
    isFamilyMember?: boolean;
    isLastInFamily?: boolean;
}

interface AccountRowContentProps {
    account: Account;
    isCurrent: boolean;
    isRefreshing: boolean;
    isSwitching: boolean;
    switchingTarget?: string | null;
    isDisabled: boolean;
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
    showLastUsed?: boolean;
    columnOrder: string[];
    columnWidths?: Record<string, number>;
    isFamilyMember?: boolean;
    isLastInFamily?: boolean;
}

// ============================================================================
// Helper functions
// ============================================================================



function isModelProtected(protectedModels: string[] | undefined, modelName: string): boolean {
    if (!protectedModels || protectedModels.length === 0) return false;
    const lowerName = modelName.toLowerCase();

    if (lowerName === 'gemini-pro') {
        return protectedModels.some((model) =>
            categorizeModel(model) === 'gemini-pro' && getModelProtectionKey(model) === 'gemini-3-pro-high',
        );
    }
    if (lowerName === 'gemini-flash') {
        return protectedModels.some((model) =>
            categorizeModel(model) === 'gemini-flash' && getModelProtectionKey(model) === 'gemini-3-flash',
        );
    }
    if (lowerName === 'claude-sonnet') {
        return protectedModels.some((model) =>
            categorizeModel(model) === 'claude' && getModelProtectionKey(model) === 'claude',
        );
    }

    const protectionKey = getModelProtectionKey(lowerName);
    return protectionKey ? protectedModels.includes(protectionKey) : false;
}

// ============================================================================
// Subcomponents
// ============================================================================

/**
 * Draggable table row component
 * Implements drag-and-drop using @dnd-kit/sortable
 */
function SortableAccountRow({
    account,
    selected,
    isRefreshing,
    isCurrent,
    isSwitching,
    switchingTarget,
    isDragging,
    onSelect,
    onSwitch,
    onRefresh,
    onViewDevice,
    onViewDetails,
    onExport,
    onDelete,
    onToggleProxy,
    onWarmup,
    onUpdateLabel,
    onViewError,
    quotaWindow,
    quotaProvider = 'gemini',
    showLastUsed,
    columnOrder,
    columnWidths,
    autoSort = false,
    isFamilyMember = false,
    isLastInFamily = false,
}: SortableRowProps) {
    const { t } = useTranslation();
    const hasAnyActiveTarget = useAccountStore((state) => state.hasAnyActiveTarget);
    const isAnyActive = hasAnyActiveTarget(account.id) || isCurrent;
    const exhaustionKind = getAccountExhaustionKind(account);
    const isExhausted = exhaustionKind !== 'none';
    const {
        attributes,
        listeners,
        setNodeRef,
        transform,
        transition,
        isDragging: isSortableDragging,
    } = useSortable({ id: account.id, disabled: autoSort });

    const style: React.CSSProperties = {
        transform: CSS.Transform.toString(transform),
        transition,
        opacity: isSortableDragging ? 0.5 : 1,
        zIndex: isSortableDragging ? 1000 : 'auto',
        borderColor: isFamilyMember ? 'var(--color-badge-border)' : undefined,
    };

    return (
        <tr
            ref={setNodeRef}
            style={style}
            className={cn(
                "group transition-colors border-b border-gray-100 dark:border-base-200",
                isFamilyMember && "bg-[rgba(var(--color-accent-rgb,147,233,190),0.02)]",
                account.validation_blocked && "bg-amber-500/[0.06] dark:bg-amber-950/20 border-l-4 border-l-amber-500",
                isAnyActive && !account.validation_blocked && "bg-[rgba(var(--color-accent-rgb),0.04)]",
                isDragging && "bg-[rgba(var(--color-accent-rgb),0.12)] shadow-lg",
                !isDragging && !isAnyActive && !account.validation_blocked && "hover:bg-gray-50 dark:hover:bg-base-200",
                !isDragging && account.validation_blocked && "hover:bg-amber-500/10 dark:hover:bg-amber-950/30",
                !isDragging && isAnyActive && !account.validation_blocked && "hover:bg-[rgba(var(--color-accent-rgb),0.08)]",
                (isExhausted || account.disabled || account.proxy_disabled) && "opacity-60 grayscale bg-slate-50/70 dark:bg-slate-900/40 hover:opacity-85 transition-opacity"
            )}
        >
            {/* Drag Handle */}
            <td className={cn(
                "pl-2 py-1 w-8 align-middle",
                isFamilyMember && "border-l-2 border-dashed border-[var(--color-badge-border)]",
                isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
            )}>
                <div
                    {...(autoSort ? {} : attributes)}
                    {...(autoSort ? {} : listeners)}
                    className={cn(
                        "flex items-center justify-center w-6 h-6 transition-colors rounded select-none",
                        autoSort
                            ? "cursor-not-allowed text-gray-300 dark:text-gray-600 opacity-40"
                            : "cursor-grab active:cursor-grabbing text-gray-400 hover:text-gray-600 dark:hover:text-gray-300 hover:bg-gray-100 dark:hover:bg-gray-700"
                    )}
                    title={autoSort ? t('accounts.drag_disabled_autosort', 'Manual reordering disabled while Auto Sort is active') : t('accounts.drag_to_reorder')}
                >
                    <GripVertical className="w-4 h-4" />
                </div>
            </td>
            {/* Checkbox */}
            <td className={cn(
                "px-2 py-1 w-10 align-middle",
                isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
            )}>
                <input
                    type="checkbox"
                    className="checkbox checkbox-sm rounded border-2 border-gray-400 dark:border-gray-500 checked:border-blue-600 checked:bg-blue-600 [--chkbg:theme(colors.blue.600)] [--chkfg:white]"
                    checked={selected}
                    onChange={onSelect}
                    disabled={isRefreshing}
                />
            </td>
            <AccountRowContent
                account={account}
                isCurrent={isCurrent}
                isRefreshing={isRefreshing}
                isSwitching={isSwitching}
                switchingTarget={switchingTarget}
                isDisabled={Boolean(account.disabled)}
                onSwitch={onSwitch}
                onRefresh={onRefresh}
                onViewDevice={onViewDevice}
                onViewDetails={onViewDetails}
                onExport={onExport}
                onDelete={onDelete}
                onToggleProxy={onToggleProxy}
                onWarmup={onWarmup}
                onUpdateLabel={onUpdateLabel}
                onViewError={onViewError}
                quotaWindow={quotaWindow}
                quotaProvider={quotaProvider}
                showLastUsed={showLastUsed}
                columnOrder={columnOrder}
                columnWidths={columnWidths}
                isFamilyMember={isFamilyMember}
                isLastInFamily={isLastInFamily}
            />
        </tr>
    );
}

/**
 * Account row content component
 * Renders email, quota, last used timestamp, and action buttons
 */
function AccountRowContent({
    account,
    isCurrent,
    isRefreshing,
    isSwitching,
    switchingTarget,
    isDisabled,
    onSwitch,
    onRefresh,
    onViewDevice,
    onViewDetails,
    onExport,
    onDelete,
    onToggleProxy,
    onWarmup,
    onUpdateLabel,
    onViewError,
    quotaWindow: _quotaWindow,
    quotaProvider = 'gemini',
    showLastUsed,
    columnOrder,
    columnWidths,
    isFamilyMember,
    isLastInFamily,
}: AccountRowContentProps) {
    const { t } = useTranslation();
    const { config, showAllQuotas } = useConfigStore();
    const isTargetActiveForAccount = useAccountStore((state) => state.isTargetActiveForAccount);
    const isPlatformActive = isTargetActiveForAccount(account.id, 'platform');
    const isIdeActive = isTargetActiveForAccount(account.id, 'ide');
    const isCliActive = isTargetActiveForAccount(account.id, 'agy');
    const isAnyActive = isPlatformActive || isIdeActive || isCliActive || isCurrent;
    const exhaustionKind = getAccountExhaustionKind(account);
    const isExhausted = exhaustionKind !== 'none';
    const validationBlockedLabel = getValidationBlockedStatusLabel(account.validation_blocked_reason, t);
    const { isActionBusy, handleCopyValidationUrl, handleOpenValidationUrl } = useValidationUrlActions();

    // Custom label editing state
    const [isEditingLabel, setIsEditingLabel] = useState(false);
    const [labelInput, setLabelInput] = useState(account.custom_label || '');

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

    // Get: List of models to display
    const pinnedModels = ensurePinnedImageSelector(
        config?.pinned_quota_models?.models || Object.keys(MODEL_CONFIG),
    );

    const isHydrogenOnly = isHydrogenOnlyTier(account.quota?.subscription_tier);

    // Filter models based on show_all flag
    const uniqueLabels = new Set<string>();
    const displayModels = sortModels(
        (showAllQuotas
            ? (account.quota?.models || []).map(m => {
                const config = MODEL_CONFIG[m.name.toLowerCase()];
                const fallbackLabel = m.display_name || (config?.i18nKey ? t(config.i18nKey) : (config?.shortLabel || config?.label || m.name));
                const label = getModelShortDisplayName(m, fallbackLabel);
                return {
                    id: m.name.toLowerCase(),
                    label: label,
                    protectedKey: config?.protectedKey || m.name.toLowerCase(),
                    data: m
                };
            })
            : resolveQuotaModels(account.quota?.models, pinnedModels).map(sel => {
                const selectorConfig = MODEL_CONFIG[sel.selectorId.toLowerCase()];
                const resolvedConfig = sel.model ? MODEL_CONFIG[sel.model.name.toLowerCase()] : undefined;
                if (!selectorConfig && !sel.model) return null;
                const dynamicShortLabel = sel.model ? getModelShortDisplayName(sel.model) : undefined;
                const fallbackLabel = sel.model?.display_name
                    || (resolvedConfig?.shortLabel || resolvedConfig?.label)
                    || (selectorConfig?.shortLabel || selectorConfig?.label)
                    || (resolvedConfig?.i18nKey ? t(resolvedConfig.i18nKey) : undefined)
                    || (selectorConfig?.i18nKey ? t(selectorConfig.i18nKey) : undefined)
                    || sel.selectorId;
                const label = dynamicShortLabel || fallbackLabel;
                return {
                    id: sel.model?.name.toLowerCase() ?? sel.selectorId.toLowerCase(),
                    label,
                    protectedKey: getModelProtectionKey(sel.model?.name ?? sel.selectorId) ?? resolvedConfig?.protectedKey ?? selectorConfig?.protectedKey ?? sel.selectorId,
                    data: sel.model,
                };
            }).filter((item): item is { id: string; label: string; protectedKey: string; data: ModelQuota | undefined } => item !== null)
    ).filter(m => {
            if (isHydrogenOnly && !showAllQuotas) {
                return m.id.includes('hydrogen') || m.label.toLowerCase().includes('hydrogen');
            }
            const isHiddenThinking = m.id.includes('thinking') && (
                showAllQuotas || (account.quota?.models || []).some(other =>
                    !other.name.toLowerCase().includes('thinking') &&
                    getModelProtectionKey(other.name) === m.protectedKey
                )
            );

            if (isHiddenThinking) return false;

            const labelKey = `${m.label}-${m.protectedKey}`;
            if (uniqueLabels.has(labelKey)) {
                return false;
            }
            if (m.data) {
                uniqueLabels.add(labelKey);
                return true;
            }
            return true;
        })
    ).filter((m, index, self) => {
        const labelKey = `${m.label}-${m.protectedKey}`;
        return self.findIndex(t => `${t.label}-${t.protectedKey}` === labelKey) === index;
    });

    const renderEmailCell = () => (
        <td key="email" className={cn(
            "px-2 py-1 align-middle min-w-[180px]",
            isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
        )}>
            <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
                <span className={cn(
                    "font-medium text-sm truncate max-w-[180px] xl:max-w-[240px] inline-block transition-colors",
                    isAnyActive ? "text-[var(--color-accent)] font-semibold" : "text-gray-900 dark:text-base-content"
                )} title={account.email}>
                    {account.email}
                </span>

                <div className="flex items-center gap-1.5 shrink-0 flex-wrap">
                    {isFamilyMember && (
                        <span 
                            className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md text-[10px] font-extrabold border select-none"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                color: 'var(--color-accent)',
                                borderColor: 'var(--color-badge-border)',
                            }}
                            title={t('accounts.family_group_desc', 'Accounts sharing the same pooled family quota')}
                        >
                            <Users className="w-2.5 h-2.5" />
                            {t('accounts.family_badge', 'Family')}
                        </span>
                    )}
                    {isPlatformActive && (
                        <span 
                            className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md text-[10px] font-extrabold border"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                color: 'var(--color-badge-text)',
                                borderColor: 'var(--color-badge-border)',
                            }}
                            title={t('accounts.table.active_in_antigravity_platform', "Active in Antigravity Platform")}
                        >
                            <span className="relative flex h-1.5 w-1.5">
                                <span className="animate-ping absolute inline-flex h-full w-full rounded-full opacity-75" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                                <span className="relative inline-flex rounded-full h-1.5 w-1.5" style={{ backgroundColor: 'var(--color-accent)', boxShadow: '0 0 6px var(--color-accent)' }}></span>
                            </span>
                            {t('accounts.table.platform', "Platform")}
                        </span>
                    )}
                    {isIdeActive && (
                        <span 
                            className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md text-[10px] font-extrabold border"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                color: 'var(--color-badge-text)',
                                borderColor: 'var(--color-badge-border)',
                            }}
                            title={t('accounts.table.active_in_antigravity_ide', "Active in Antigravity IDE")}
                        >
                            <span className="relative flex h-1.5 w-1.5">
                                <span className="animate-ping absolute inline-flex h-full w-full rounded-full opacity-75" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                                <span className="relative inline-flex rounded-full h-1.5 w-1.5" style={{ backgroundColor: 'var(--color-accent)', boxShadow: '0 0 6px var(--color-accent)' }}></span>
                            </span>
                            IDE
                        </span>
                    )}
                    {isCliActive && (
                        <span 
                            className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-md bg-teal-500/15 dark:bg-teal-500/20 text-teal-600 dark:text-teal-400 text-[10px] font-extrabold border border-teal-500/30"
                            title={t('accounts.table.active_in_antigravity_cli', "Active in Antigravity CLI")}
                        >
                            <span className="relative flex h-1.5 w-1.5">
                                <span className="animate-ping absolute inline-flex h-full w-full rounded-full bg-teal-400 opacity-75"></span>
                                <span className="relative inline-flex rounded-full h-1.5 w-1.5 bg-teal-500 shadow-[0_0_6px_#14b8a6]"></span>
                            </span>
                            CLI
                        </span>
                    )}
                    {!isPlatformActive && !isIdeActive && !isCliActive && isCurrent && (
                        <span 
                            className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[10px] font-extrabold border"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                color: 'var(--color-badge-text)',
                                borderColor: 'var(--color-badge-border)',
                            }}
                            title={t('accounts.table.active_in_antigravity', "Active in Antigravity")}
                        >
                            <span className="relative flex h-1.5 w-1.5">
                                <span className="animate-ping absolute inline-flex h-full w-full rounded-full opacity-75" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                                <span className="relative inline-flex rounded-full h-1.5 w-1.5" style={{ backgroundColor: 'var(--color-accent)', boxShadow: '0 0 6px var(--color-accent)' }}></span>
                            </span>
                            {t('accounts.table.active', "Active")}
                        </span>
                    )}
                    {isDisabled && (
                        <span
                            className="px-2 py-0.5 rounded-md bg-rose-100 dark:bg-rose-900/50 text-rose-700 dark:text-rose-300 text-[10px] font-bold flex items-center gap-1 shadow-sm border border-rose-200/50"
                        >
                            <Ban className="w-2.5 h-2.5" />
                            <span>{t('accounts.disabled')}</span>
                        </span>
                    )}

                    {account.proxy_disabled && (
                        <span
                            className="px-2 py-0.5 rounded-md bg-orange-100 dark:bg-orange-900/50 text-orange-700 dark:text-orange-300 text-[10px] font-bold flex items-center gap-1 shadow-sm border border-orange-200/50"
                        >
                            <Ban className="w-2.5 h-2.5" />
                            <span>{t('accounts.proxy_disabled')}</span>
                        </span>
                    )}

                    {account.quota?.is_forbidden && (
                        <button
                            type="button"
                            onClick={(e) => { e.stopPropagation(); onViewError(); }}
                            className="px-2 py-0.5 rounded-md bg-red-100 hover:bg-red-200 dark:bg-red-900/50 dark:hover:bg-red-900/80 text-red-600 dark:text-red-400 text-[10px] font-bold flex items-center gap-1 shadow-sm border border-red-200/60 dark:border-red-800/60 cursor-pointer transition-colors"
                            title={t('accounts.click_to_view_error', 'Click to view error details')}
                        >
                            <Lock className="w-2.5 h-2.5" />
                            <span className="underline decoration-dotted underline-offset-2">{t('accounts.forbidden')}</span>
                        </button>
                    )}
                    {account.validation_blocked && (
                        <button
                            type="button"
                            onClick={(e) => { e.stopPropagation(); onViewError(); }}
                            className={cn(
                                "px-2 py-0.5 rounded-md text-[10px] font-bold flex items-center gap-1 shadow-sm border cursor-pointer transition-colors",
                                isValidationBlockedTos(account.validation_blocked_reason)
                                    ? "bg-red-100 hover:bg-red-200 dark:bg-red-900/50 dark:hover:bg-red-900/80 text-red-600 dark:text-red-400 border-red-200/60 dark:border-red-800/60"
                                    : "bg-amber-100 hover:bg-amber-200 dark:bg-amber-900/50 dark:hover:bg-amber-900/80 text-amber-700 dark:text-amber-400 border-amber-200/60 dark:border-amber-800/60"
                            )}
                            title={t('accounts.click_to_view_error', 'Click to view verification details and link')}
                        >
                            {isValidationBlockedTos(account.validation_blocked_reason) ? (
                                <AlertTriangle className="w-2.5 h-2.5" />
                            ) : (
                                <Clock className="w-2.5 h-2.5" />
                            )}
                            <span className="underline decoration-dotted underline-offset-2">{validationBlockedLabel}</span>
                        </button>
                    )}
                    {account.needs_reauth && (
                        <button
                            type="button"
                            onClick={(e) => {
                                e.stopPropagation();
                                window.dispatchEvent(new CustomEvent('shield:open-reauth-modal', { detail: { email: account.email } }));
                            }}
                            className="px-2 py-0.5 rounded-md text-[10px] font-bold flex items-center gap-1 shadow-sm border cursor-pointer transition-colors animate-pulse hover:animate-none motion-reduce:animate-none"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                borderColor: 'var(--color-badge-border)',
                                color: 'var(--color-accent)',
                                boxShadow: '0 0 8px var(--color-accent-glow)',
                            }}
                            title={t('accounts.needs_reauth_tooltip', 'Missing auth/aicode scope required by Antigravity v2.40+. Click to re-login (open in browser or copy URL).')}
                        >
                            <LogIn className="w-2.5 h-2.5" />
                            <span className="underline decoration-dotted underline-offset-2">{t('accounts.relogin_badge', 'Re-login')}</span>
                        </button>
                    )}

                    {isExhausted && (
                        <span
                            className="px-2 py-0.5 rounded-md bg-slate-200/90 dark:bg-slate-800 text-slate-600 dark:text-slate-400 text-[10px] font-bold flex items-center gap-1 shadow-sm border border-slate-300/60 dark:border-slate-700/60"
                            title={exhaustionKind === 'five_hour'
                                ? t('dashboard.velocity_gauge.session_exhausted_title', '5-Hour Session Quota Exhausted (0% Remaining)')
                                : t('accounts.exhausted_tooltip', 'Weekly and 5-hour quotas are exhausted. Waiting for cycle reset.')}
                        >
                            <Clock className="w-2.5 h-2.5 text-slate-500" />
                            <span>
                                {exhaustionKind === 'five_hour'
                                    ? t('dashboard.velocity_gauge.session_exhausted_badge', '⏳ 5H Quota Exhausted (0%)').replace(/^⏳\s*/, '')
                                    : t('accounts.exhausted', 'Quota Exhausted')}
                            </span>
                        </span>
                    )}

                    {account.quota?.subscription_tier && (() => {
                        const tier = account.quota.subscription_tier.toLowerCase();
                        if (tier.includes('restricted') || tier.includes('3501')) {
                            return (
                                <span className="flex items-center gap-1 px-2 py-0.5 rounded-md bg-amber-500/15 text-amber-600 dark:text-amber-400 border border-amber-500/30 text-[10px] font-bold shadow-sm hover:scale-105 transition-transform cursor-default" title={account.quota.subscription_tier}>
                                    <AlertTriangle className="w-2.5 h-2.5" />
                                    {t('accounts.tier.region_blocked', 'REGION BLOCKED')}
                                </span>
                            );
                        } else if (tier.includes('ultra')) {
                            return (
                                <span className="flex items-center gap-1 px-2 py-0.5 rounded-md bg-gradient-to-r from-purple-600 to-pink-600 text-white text-[10px] font-bold shadow-sm hover:scale-105 transition-transform cursor-default">
                                    <Gem className="w-2.5 h-2.5 fill-current" />
                                    {t('accounts.ultra')}
                                </span>
                            );
                        } else if (tier.includes('pro')) {
                            const isTrial = tier.includes('trial');
                            return (
                                <span className="relative inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-gradient-to-r from-emerald-600 via-teal-600 to-[#129a5f] text-white text-[10px] font-bold shadow-sm hover:scale-105 transition-transform cursor-default" title={account.quota.subscription_tier}>
                                    <Diamond className="w-2.5 h-2.5 fill-current" />
                                    {t('accounts.pro')}
                                    {isTrial && (
                                        <span className="inline-flex items-center gap-0.5 px-1 py-0.2 rounded bg-amber-400 text-amber-950 text-[8px] font-black tracking-wider uppercase ml-1 shadow-2xs" title={t('accounts.table.trial_account', "Trial Account")}>
                                            <svg className="w-2 h-2 fill-current" viewBox="0 0 24 24"><path d="M12 2l2.4 7.4h7.6l-6.2 4.5 2.4 7.4-6.2-4.5-6.2 4.5 2.4-7.4-6.2-4.5h7.6z"/></svg>
                                            {t('accounts.table.trial', "trial")}
                                        </span>
                                    )}
                                </span>
                            );
                        } else {
                            return (
                                <span className="flex items-center gap-1 px-2 py-0.5 rounded-md bg-gray-100 dark:bg-white/10 text-gray-600 dark:text-gray-400 text-[10px] font-bold shadow-sm border border-gray-200 dark:border-white/10 hover:bg-gray-200 transition-colors cursor-default" title={t('accounts.card.google_ai_free', "Google AI Free")}>
                                    <Circle className="w-2.5 h-2.5" />
                                    {t('accounts.free')}
                                </span>
                            );
                        }
                    })()}

                    {account.custom_label && !isEditingLabel && (
                        <span className="flex items-center gap-1 px-2 py-0.5 rounded-md bg-orange-100 dark:bg-orange-900/40 text-orange-700 dark:text-orange-300 text-[10px] font-bold shadow-sm border border-orange-200/50 dark:border-orange-800/50">
                            <Tag className="w-2.5 h-2.5" />
                            {account.custom_label}
                        </span>
                    )}

                    {isEditingLabel && (
                        <div className="flex items-center gap-1">
                            <input
                                type="text"
                                className="px-1.5 py-0.5 text-[10px] w-20 border border-orange-300 dark:border-orange-700 rounded focus:outline-none focus:ring-1 focus:ring-orange-500 bg-white dark:bg-base-200"
                                placeholder={t('accounts.custom_label_placeholder', 'Label')}
                                value={labelInput}
                                onChange={(e) => setLabelInput(e.target.value)}
                                onKeyDown={handleKeyDown}
                                autoFocus
                                maxLength={15}
                                onClick={(e) => e.stopPropagation()}
                            />
                            <button
                                className="p-0.5 text-green-600 hover:bg-green-50 dark:hover:bg-green-900/30 rounded transition-all"
                                onClick={(e) => { e.stopPropagation(); handleSaveLabel(); }}
                            >
                                <Check className="w-3 h-3" />
                            </button>
                            <button
                                className="p-0.5 text-gray-400 hover:text-red-600 hover:bg-red-50 dark:hover:bg-red-900/30 rounded transition-all"
                                onClick={(e) => { e.stopPropagation(); handleCancelLabel(); }}
                            >
                                <X className="w-3 h-3" />
                            </button>
                        </div>
                    )}
                </div>
            </div>
        </td>
    );

    const renderModelsCell = () => {
        const isTos = isAccountTosViolation(account);
        const validationUrl = extractAccountValidationUrl(account);
        const hasValidationUrl = Boolean(validationUrl);

        return (
            <td
                key="models"
                style={columnWidths?.models ? { width: `${columnWidths.models}px`, maxWidth: `${columnWidths.models}px` } : { width: '420px', maxWidth: '420px' }}
                className={cn(
                    "px-2 py-1 align-middle min-w-[260px]",
                    isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
                )}
            >
                {isTos ? (
                    <div className="flex flex-col gap-1.5 py-1.5 px-2.5 rounded-xl border bg-red-500/10 dark:bg-red-900/20 border-red-500/30 dark:border-red-500/30 shadow-sm animate-fadeIn min-w-0 overflow-hidden">
                        <div className="flex items-center justify-between gap-2 min-w-0">
                            <div className="flex items-center gap-1.5 min-w-0">
                                <div className="p-1 rounded-md bg-red-500/20 text-red-600 dark:text-red-400 shrink-0">
                                    <AlertTriangle className="w-3.5 h-3.5" />
                                </div>
                                <span className="text-xs font-bold text-red-800 dark:text-red-300 truncate">
                                    {t('accounts.tos_violation_title', 'Suspended: Google Terms of Service')}
                                </span>
                            </div>
                            <button
                                type="button"
                                onClick={(e) => {
                                    e.stopPropagation();
                                    onViewError();
                                }}
                                className="inline-flex items-center gap-1 px-1.5 py-0.5 text-[11px] font-semibold text-blue-600 dark:text-blue-400 hover:text-blue-700 hover:underline shrink-0 cursor-pointer"
                                title={t('accounts.view_error_details_tooltip', 'View full error details')}
                            >
                                <span>{t('accounts.view_error', 'View Error')}</span>
                            </button>
                        </div>
                        <div className="flex items-center gap-1 flex-wrap">
                            {hasValidationUrl ? (
                                <>
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            openExternalUrl(validationUrl!);
                                        }}
                                        className="inline-flex items-center gap-1 px-2 py-0.5 text-[11px] font-bold bg-red-600 hover:bg-red-700 text-white rounded-md shadow-sm shadow-red-500/20 transition-all duration-200 active:scale-95 cursor-pointer shrink-0"
                                        title={t('accounts.submit_appeal_tooltip', 'Open Google official appeal form in browser')}
                                    >
                                        <ExternalLink className="w-3 h-3" />
                                        <span>{t('accounts.submit_appeal_btn', 'Submit Appeal')}</span>
                                    </button>
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            copyToClipboard(validationUrl!);
                                            showToast(t('accounts.appeal_url_copied', 'Appeal link copied to clipboard'), 'success');
                                        }}
                                        className="p-1 text-gray-500 hover:text-gray-700 dark:text-gray-400 dark:hover:text-gray-200 hover:bg-red-500/20 rounded-md transition-colors cursor-pointer shrink-0"
                                        title={t('accounts.copy_appeal_url', 'Copy Appeal Link')}
                                    >
                                        <Copy className="w-3 h-3" />
                                    </button>
                                </>
                            ) : null}
                            <button
                                type="button"
                                onClick={(e) => {
                                    e.stopPropagation();
                                    if (onRefresh) onRefresh();
                                }}
                                className="inline-flex items-center gap-1 px-2 py-0.5 text-[11px] font-bold text-red-700 dark:text-red-300 hover:bg-red-500/20 rounded-md border border-red-500/40 transition-all duration-200 active:scale-95 cursor-pointer shrink-0"
                                title={t('accounts.recheck_tooltip', 'Clear block status and re-check account quota')}
                            >
                                <RefreshCw className={cn("w-3 h-3", isRefreshing && "animate-spin")} />
                                <span>{t('accounts.recheck_btn', 'Re-check')}</span>
                            </button>
                        </div>
                    </div>
                ) : account.validation_blocked ? (
                    <div className="flex flex-col gap-1.5 py-1.5 px-2.5 rounded-xl border bg-amber-500/10 dark:bg-amber-900/20 border-amber-500/30 dark:border-amber-500/30 shadow-sm animate-fadeIn min-w-0 overflow-hidden">
                        <div className="flex items-center justify-between gap-2 min-w-0">
                            <div className="flex items-center gap-1.5 min-w-0">
                                <div className="p-1 rounded-md bg-amber-500/20 text-amber-600 dark:text-amber-400 shrink-0">
                                    <Clock className="w-3.5 h-3.5" />
                                </div>
                                <span className="text-xs font-bold text-amber-800 dark:text-amber-300 truncate">
                                    {hasValidationUrl
                                        ? t('accounts.browser_verification_msg', 'Browser verification available')
                                        : t('accounts.verification_required_table_msg', 'Verification required — see guide')}
                                </span>
                            </div>
                            <button
                                type="button"
                                onClick={(e) => {
                                    e.stopPropagation();
                                    onViewError();
                                }}
                                className="inline-flex items-center gap-1 px-1.5 py-0.5 text-[11px] font-semibold text-blue-600 dark:text-blue-400 hover:text-blue-700 hover:underline shrink-0 cursor-pointer"
                                title={t('accounts.view_error_details_tooltip', 'View full error details')}
                            >
                                <span>{t('accounts.view_error', 'View Error')}</span>
                            </button>
                        </div>
                        <div className="flex items-center gap-1 flex-wrap">
                            {hasValidationUrl ? (
                                <>
                                    <button
                                        type="button"
                                        disabled={isActionBusy(account.id, 'open')}
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            void handleOpenValidationUrl(account, validationUrl);
                                        }}
                                        className="inline-flex items-center gap-1 px-2 py-0.5 text-[11px] font-bold bg-blue-600 hover:bg-blue-700 disabled:opacity-60 text-white rounded-md shadow-sm shadow-blue-500/20 transition-all duration-200 active:scale-95 cursor-pointer shrink-0"
                                        title={t('accounts.verify_in_browser_tooltip', 'Open Google verification session in browser')}
                                    >
                                        {isActionBusy(account.id, 'open') ? (
                                            <RefreshCw className="w-3 h-3 animate-spin" />
                                        ) : (
                                            <ExternalLink className="w-3 h-3" />
                                        )}
                                        <span>{t('accounts.verify_in_browser_btn', 'Verify in Browser')}</span>
                                    </button>
                                    <button
                                        type="button"
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            openVerificationQrModal(account.email, validationUrl!, account.id);
                                        }}
                                        className="inline-flex items-center gap-1 px-2 py-0.5 text-[11px] font-bold bg-blue-50 hover:bg-blue-100 dark:bg-blue-900/30 dark:hover:bg-blue-900/50 text-blue-700 dark:text-blue-300 rounded-md border border-blue-300/60 dark:border-blue-700/60 transition-all duration-200 active:scale-95 cursor-pointer shrink-0"
                                        title={t('accounts.scan_with_phone_tooltip', 'Show QR code to scan with another mobile phone')}
                                    >
                                        <QrCode className="w-3 h-3" />
                                        <span>{t('accounts.scan_qr_btn', 'Scan with Phone')}</span>
                                    </button>
                                    <button
                                        type="button"
                                        disabled={isActionBusy(account.id, 'copy')}
                                        onClick={(e) => {
                                            e.stopPropagation();
                                            void handleCopyValidationUrl(account, validationUrl);
                                        }}
                                        className="p-1 text-gray-500 hover:text-gray-700 dark:text-gray-400 dark:hover:text-gray-200 hover:bg-amber-500/20 disabled:opacity-60 rounded-md transition-colors cursor-pointer shrink-0"
                                        title={t('accounts.copy_validation_url', 'Copy Verification Link')}
                                    >
                                        {isActionBusy(account.id, 'copy') ? (
                                            <RefreshCw className="w-3 h-3 animate-spin" />
                                        ) : (
                                            <Copy className="w-3 h-3" />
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
                                className="inline-flex items-center gap-1 px-2 py-0.5 text-[11px] font-bold bg-amber-500/20 hover:bg-amber-500/30 text-amber-800 dark:text-amber-300 rounded-md border border-amber-500/40 transition-all duration-200 active:scale-95 cursor-pointer shrink-0"
                                title={t('accounts.verification_method_2_title', 'Google Cloud Shell SMS Verification Guide')}
                            >
                                <BookOpen className="w-3 h-3" />
                                <span>{t('accounts.open_guide_btn', 'View Guide')}</span>
                            </button>
                            <button
                                type="button"
                                onClick={(e) => {
                                    e.stopPropagation();
                                    if (onRefresh) onRefresh();
                                }}
                                className="inline-flex items-center gap-1 px-2 py-0.5 text-[11px] font-bold text-amber-700 dark:text-amber-300 hover:bg-amber-500/20 rounded-md border border-amber-500/40 transition-all duration-200 active:scale-95 cursor-pointer shrink-0"
                                title={t('accounts.recheck_tooltip', 'Clear block status and re-check account quota')}
                            >
                                <RefreshCw className={cn("w-3 h-3", isRefreshing && "animate-spin")} />
                                <span>{t('accounts.recheck_btn', 'Re-check')}</span>
                            </button>
                        </div>
                    </div>
                ) : (isDisabled || account.quota?.is_forbidden ? (
                <div className="flex items-center justify-center gap-3 py-1.5 px-4 rounded-xl border group/error bg-red-50/50 dark:bg-red-900/10 border-red-100/50 dark:border-red-900/20">
                    <div className="flex items-center gap-1.5 text-red-600 dark:text-red-400">
                        {account.quota?.is_forbidden ? <Lock className="w-3.5 h-3.5" /> : <Ban className="w-3.5 h-3.5" />}
                        <span className="text-[11px] font-bold text-red-700/80 dark:text-red-400">
                            {isDisabled ? t('accounts.status.disabled') : t('accounts.forbidden_msg')}
                        </span>
                    </div>
                    <div className="w-px h-3 bg-red-200 dark:bg-red-800/50" />
                    <button
                        onClick={(e) => { e.stopPropagation(); onViewError(); }}
                        className="text-[10px] font-medium text-blue-600 dark:text-blue-400 hover:underline flex items-center gap-0.5"
                    >
                        {t('accounts.view_error')}
                    </button>
                </div>
            ) : (
                <div className={cn(
                    "grid gap-x-2 gap-y-1 py-0 max-w-[390px]",
                    displayModels.length === 1 ? "grid-cols-1" : "grid-cols-2"
                )}>
                    {displayModels.map((model) => {
                        const modelData = model.data;
                        return (
                            <QuotaItem
                                key={model.id}
                                label={model.label}
                                percentage={modelData?.percentage || 0}
                                resetTime={modelData?.reset_time}
                                isProtected={isModelProtected(account.protected_models, model.protectedKey)}
                                liveLimit={getLiveLimitForModel(account, model.id, model.protectedKey)}
                                Icon={MODEL_CONFIG[model.id]?.Icon || Bot}
                            />
                        );
                    })}
                </div>
            ))}
        </td>
    );
};

    const renderFiveHourCell = () => {
        if (account.validation_blocked) {
            return (
                <td key="five_hour" className={cn(
                    "px-2 py-1 align-middle whitespace-nowrap w-[86px] min-w-[80px]",
                    isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
                )}>
                    <span className="text-[11px] text-amber-600/70 dark:text-amber-400/70 font-mono px-2 py-0.5 rounded bg-amber-500/10 border border-amber-500/20">
                        —
                    </span>
                </td>
            );
        }

        const fiveHour = getAccountFiveHourReset(account, quotaProvider);
        if (!fiveHour.isAvailable) {
            return (
                <td key="five_hour" className={cn(
                    "px-2 py-1 align-middle whitespace-nowrap w-[86px] min-w-[80px]",
                    isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
                )}>
                    <span className="text-[10px] text-slate-400 dark:text-slate-500 font-mono px-1.5 py-0.5 rounded bg-slate-100 dark:bg-slate-800">
                        {t('accounts.table.n_a_free', "N/A (Free)")}
                    </span>
                </td>
            );
        }
        const isReady = fiveHour.isReady;
        const isWarmed = fiveHour.isWarmed;
        const formattedRemaining = `${fiveHour.hoursInDay}h ${fiveHour.minutesInHour}m`;
        const readyTooltip = `${quotaProvider.toUpperCase()} 5H: ${t('accounts.five_hour_ready_tooltip', 'Quota fully available (No waiting time)')}`;
        const warmedTooltip = `${quotaProvider.toUpperCase()} 5H: ${t('accounts.five_hour_warmed_tooltip', {
            time: formattedRemaining,
            defaultValue: `Warm (100% Available) — 5H Reset in ${formattedRemaining}`,
        })}`;
        const countdownTooltip = fiveHour.resetTime
            ? `${quotaProvider.toUpperCase()} 5H Reset: ${new Date(fiveHour.resetTime).toLocaleString()}`
            : readyTooltip;

        return (
            <td key="five_hour" className={cn(
                "px-2 py-1 align-middle whitespace-nowrap w-[86px] min-w-[80px]",
                isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
            )}>
                <div className="flex items-center gap-1.5" title={isWarmed ? warmedTooltip : (isReady ? readyTooltip : countdownTooltip)}>
                    {isWarmed ? (
                        <div className="flex items-center gap-1">
                            <Clock className="w-3.5 h-3.5 text-amber-500 shrink-0" />
                            <span className="font-mono text-xs font-bold text-amber-600 dark:text-amber-400">
                                {formattedRemaining}
                            </span>
                        </div>
                    ) : isReady ? (
                        <div className="flex items-center gap-1">
                            <Check className="w-3.5 h-3.5 shrink-0" style={{ color: 'var(--color-accent)' }} strokeWidth={2.5} />
                            <span className="font-mono text-xs font-bold text-[var(--color-accent)]">
                                {t('common.ready', 'Ready')}
                            </span>
                        </div>
                    ) : (
                        <div className="flex items-center gap-1.5">
                            <Clock className="w-3.5 h-3.5 text-cyan-500 shrink-0" />
                            <span className="font-mono text-xs font-bold text-cyan-600 dark:text-cyan-400">
                                {formattedRemaining}
                            </span>
                        </div>
                    )}
                </div>
            </td>
        );
    };

    const renderWeeklyCell = () => {
        if (account.validation_blocked) {
            return (
                <td key="weekly" className={cn(
                    "px-2 py-1 align-middle whitespace-nowrap w-[118px] min-w-[114px]",
                    isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
                )}>
                    <span className="text-[11px] text-amber-600/70 dark:text-amber-400/70 font-mono px-2 py-0.5 rounded bg-amber-500/10 border border-amber-500/20">
                        —
                    </span>
                </td>
            );
        }

        return (
            <td key="weekly" className={cn(
                "px-2 py-1 align-middle whitespace-nowrap w-[118px] min-w-[114px]",
                isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
            )}>
                <WeeklyCountdown account={account} provider={quotaProvider} layout="table" />
            </td>
        );
    };

    const renderLastUsedCell = () => (
        <td key="last_used" className={cn(
            "px-2 py-1 align-middle w-[85px] min-w-[80px]",
            isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
        )}>
            <div className="flex flex-col">
                <span className="text-xs font-medium text-gray-600 dark:text-gray-400 font-mono whitespace-nowrap">
                    {new Date(account.last_used * 1000).toLocaleDateString()}
                </span>
                <span className="text-[10px] text-gray-400 dark:text-gray-500 font-mono whitespace-nowrap leading-tight">
                    {new Date(account.last_used * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}
                </span>
            </div>
        </td>
    );

    return (
        <>
            {columnOrder.map((colId) => {
                if (colId === 'email') return renderEmailCell();
                if (colId === 'models') return renderModelsCell();
                if (colId === 'five_hour') return renderFiveHourCell();
                if (colId === 'weekly') return renderWeeklyCell();
                if (colId === 'last_used' && showLastUsed) return renderLastUsedCell();
                return null;
            })}

            {/* 操作列 */}
            <td className={cn(
                "px-1.5 py-1 text-center align-middle w-[210px] min-w-[205px] whitespace-nowrap transition-colors",
                isAnyActive
                    ? "bg-[#ecfdf5] dark:bg-[#07251e]"
                    : isExhausted
                        ? "bg-slate-50 dark:bg-[#0c1422]"
                        : "bg-white dark:bg-base-100",
                !isAnyActive && !isExhausted && "group-hover:bg-gray-50 dark:group-hover:bg-base-200",
                isAnyActive && "group-hover:bg-emerald-50/80 dark:group-hover:bg-[#0a2f26]",
                isFamilyMember && "border-r-2 border-dashed border-[var(--color-badge-border)]",
                isFamilyMember && isLastInFamily && "border-b-2 border-dashed border-[var(--color-badge-border)]"
            )}>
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
                    layout="table"
                />
            </td>
        </>
    );
}

// ============================================================================
// 主组件
// ============================================================================

/**
 * Account Table Component
 * 支持拖拽排序、多选、批量操作等功能
 */
const DEFAULT_COLUMN_ORDER = ['email', 'models', 'five_hour', 'weekly', 'last_used'];

function AccountTable({
    accounts,
    selectedIds,
    refreshingIds,
    onToggleSelect,
    onToggleAll,
    currentAccountId,
    switchingAccountId,
    switchingTarget,
    onSwitch,
    onRefresh,
    onViewDevice,
    onViewDetails,
    onExport,
    onDelete,
    onToggleProxy,
    onReorder,
    onWarmup,
    onUpdateLabel,
    onViewError,
    quotaWindow,
    quotaProvider = 'gemini',
    showLastUsed = false,
    autoSort = false,
    accountFamilyMap: propAccountFamilyMap,
}: AccountTableProps) {
    const { t } = useTranslation();

    const [activeId, setActiveId] = useState<string | null>(null);

    const [columnOrder, setColumnOrder] = useState<string[]>(() => {
        try {
            const saved = localStorage.getItem('accounts_column_order');
            if (saved) {
                const parsed = JSON.parse(saved);
                if (Array.isArray(parsed) && parsed.length > 0) {
                    const combined = [...parsed.filter((c: string) => DEFAULT_COLUMN_ORDER.includes(c))];
                    for (const def of DEFAULT_COLUMN_ORDER) {
                        if (!combined.includes(def)) combined.push(def);
                    }
                    return combined;
                }
            }
        } catch {
            // ignore
        }
        return [...DEFAULT_COLUMN_ORDER];
    });

    const [columnWidths, setColumnWidths] = useState<Record<string, number>>(() => {
        const defaults: Record<string, number> = {
            email: 220,
            models: 420,
            five_hour: 90,
            weekly: 120,
            last_used: 90,
        };
        try {
            const saved = localStorage.getItem('accounts_column_widths');
            if (saved) {
                const parsed = JSON.parse(saved);
                if (parsed && typeof parsed === 'object') {
                    return { ...defaults, ...parsed };
                }
            }
        } catch {
            // ignore
        }
        return defaults;
    });

    const handleResizeStart = (colId: string, e: React.MouseEvent) => {
        e.preventDefault();
        e.stopPropagation();
        const th = (e.currentTarget as HTMLElement).parentElement;
        const startX = e.clientX;
        const startWidth = columnWidths[colId] ?? th?.getBoundingClientRect().width ?? 120;
        const minWidths: Record<string, number> = {
            email: 140,
            models: 280,
            five_hour: 72,
            weekly: 100,
            last_used: 72,
        };
        const minWidth = minWidths[colId] ?? 80;

        const onMouseMove = (moveEvent: MouseEvent) => {
            const nextWidth = Math.max(minWidth, Math.round(startWidth + (moveEvent.clientX - startX)));
            setColumnWidths((prev) => ({ ...prev, [colId]: nextWidth }));
        };

        const onMouseUp = (upEvent: MouseEvent) => {
            const finalWidth = Math.max(minWidth, Math.round(startWidth + (upEvent.clientX - startX)));
            setColumnWidths((prev) => {
                const updated = { ...prev, [colId]: finalWidth };
                try {
                    localStorage.setItem('accounts_column_widths', JSON.stringify(updated));
                } catch {
                    // ignore
                }
                return updated;
            });
            window.removeEventListener('mousemove', onMouseMove);
            window.removeEventListener('mouseup', onMouseUp);
        };

        window.addEventListener('mousemove', onMouseMove);
        window.addEventListener('mouseup', onMouseUp);
    };

    const handleColumnDrop = (draggedId: string, targetId: string) => {
        if (draggedId === targetId) return;
        setColumnOrder((prev) => {
            const oldIndex = prev.indexOf(draggedId);
            const newIndex = prev.indexOf(targetId);
            if (oldIndex === -1 || newIndex === -1) return prev;
            const newOrder = [...prev];
            const [removed] = newOrder.splice(oldIndex, 1);
            newOrder.splice(newIndex, 0, removed);
            try {
                localStorage.setItem('accounts_column_order', JSON.stringify(newOrder));
            } catch {
                // ignore
            }
            return newOrder;
        });
    };

    // Config: Drag sensor
    const sensors = useSensors(
        useSensor(PointerSensor, {
            activationConstraint: { distance: 8 }, // 需要移动 8px 才触发拖拽
        }),
        useSensor(KeyboardSensor, {
            coordinateGetter: sortableKeyboardCoordinates,
        })
    );

    const accountIds = useMemo(() => accounts.map(a => a.id), [accounts]);
    const activeAccount = useMemo(() => accounts.find(a => a.id === activeId), [accounts, activeId]);

    const handleDragStart = (event: DragStartEvent) => {
        setActiveId(event.active.id as string);
    };

    const handleDragEnd = (event: DragEndEvent) => {
        const { active, over } = event;
        setActiveId(null);

        if (over && active.id !== over.id) {
            const oldIndex = accountIds.indexOf(active.id as string);
            const newIndex = accountIds.indexOf(over.id as string);

            if (oldIndex !== -1 && newIndex !== -1 && onReorder) {
                onReorder(arrayMove(accountIds, oldIndex, newIndex));
            }
        }
    };

    const renderColumnHeader = (colId: string) => {
        const commonHeaderProps = {
            draggable: true,
            onDragStart: (e: React.DragEvent) => {
                e.dataTransfer.setData('text/plain', colId);
                e.dataTransfer.effectAllowed = 'move';
            },
            onDragOver: (e: React.DragEvent) => {
                e.preventDefault();
                e.dataTransfer.dropEffect = 'move';
            },
            onDrop: (e: React.DragEvent) => {
                e.preventDefault();
                const draggedId = e.dataTransfer.getData('text/plain');
                if (draggedId) handleColumnDrop(draggedId, colId);
            },
            title: t('accounts.drag_column_to_reorder', 'Drag column header to reorder'),
        };

        const renderResizeHandle = (colId: string) => (
            <div
                onMouseDown={(e) => handleResizeStart(colId, e)}
                onClick={(e) => e.stopPropagation()}
                draggable={false}
                onDragStart={(e) => e.preventDefault()}
                title={t('accounts.drag_to_resize_column', 'Drag to resize column')}
                className="absolute top-0 right-0 h-full w-1.5 cursor-col-resize hover:bg-[var(--color-accent)]/60 active:bg-[var(--color-accent)] transition-colors z-10"
            />
        );

        if (colId === 'email') {
            return (
                <th
                    key="email"
                    {...commonHeaderProps}
                    style={{ width: `${columnWidths.email ?? 220}px` }}
                    className="relative px-2 py-1 text-left rtl:text-right text-xs font-medium text-gray-500 dark:text-gray-400 uppercase tracking-wider min-w-[140px] whitespace-nowrap cursor-grab active:cursor-grabbing select-none hover:bg-gray-100 dark:hover:bg-base-300 transition-colors"
                >
                    <div className="flex items-center gap-1 pr-2">
                        <GripVertical className="w-3 h-3 text-gray-400 opacity-60 shrink-0" />
                        <span>{t('accounts.table.email')}</span>
                    </div>
                    {renderResizeHandle('email')}
                </th>
            );
        }
        if (colId === 'models') {
            return (
                <th
                    key="models"
                    {...commonHeaderProps}
                    style={{ width: `${columnWidths.models ?? 420}px` }}
                    className="relative px-2 py-1 text-left rtl:text-right text-xs font-medium text-gray-500 dark:text-gray-400 uppercase tracking-wider min-w-[260px] whitespace-nowrap cursor-grab active:cursor-grabbing select-none hover:bg-gray-100 dark:hover:bg-base-300 transition-colors"
                >
                    <div className="flex items-center gap-1 pr-2">
                        <GripVertical className="w-3 h-3 text-gray-400 opacity-60 shrink-0" />
                        <span>{t('accounts.table.quota')}</span>
                    </div>
                    {renderResizeHandle('models')}
                </th>
            );
        }
        if (colId === 'five_hour') {
            return (
                <th
                    key="five_hour"
                    {...commonHeaderProps}
                    style={{ width: `${columnWidths.five_hour ?? 90}px` }}
                    className="relative px-2 py-1 text-left rtl:text-right text-xs font-medium text-gray-500 dark:text-gray-400 uppercase tracking-wider min-w-[72px] whitespace-nowrap cursor-grab active:cursor-grabbing select-none hover:bg-gray-100 dark:hover:bg-base-300 transition-colors"
                >
                    <div className="flex items-center gap-1 pr-2">
                        <GripVertical className="w-3 h-3 text-gray-400 opacity-60 shrink-0" />
                        <span>{t('accounts.table.five_hour_countdown', '5H Reset')}</span>
                    </div>
                    {renderResizeHandle('five_hour')}
                </th>
            );
        }
        if (colId === 'weekly') {
            return (
                <th
                    key="weekly"
                    {...commonHeaderProps}
                    style={{ width: `${columnWidths.weekly ?? 120}px` }}
                    className="relative px-2 py-1 text-left rtl:text-right text-xs font-medium text-gray-500 dark:text-gray-400 uppercase tracking-wider min-w-[100px] whitespace-nowrap cursor-grab active:cursor-grabbing select-none hover:bg-gray-100 dark:hover:bg-base-300 transition-colors"
                >
                    <div className="flex items-center justify-between gap-1 pr-2">
                        <div className="flex items-center gap-1">
                            <GripVertical className="w-3 h-3 text-gray-400 opacity-60 shrink-0" />
                            <span>{t('accounts.table.weekly_countdown', 'Weekly Reset')}</span>
                        </div>
                        <HelpTooltip
                            text={t(
                                'accounts.table.weekly_info_tooltip',
                                'The 7 boxes represent the days of the weekly cycle; the percentage bar below shows the usable weekly token quota.'
                            )}
                            placement="bottom"
                            iconSize={13}
                            className="shrink-0 normal-case"
                        />
                    </div>
                    {renderResizeHandle('weekly')}
                </th>
            );
        }
        if (colId === 'last_used' && showLastUsed) {
            return (
                <th
                    key="last_used"
                    {...commonHeaderProps}
                    style={{ width: `${columnWidths.last_used ?? 90}px` }}
                    className="relative px-2 py-1 text-left rtl:text-right text-xs font-medium text-gray-500 dark:text-gray-400 uppercase tracking-wider min-w-[72px] whitespace-nowrap cursor-grab active:cursor-grabbing select-none hover:bg-gray-100 dark:hover:bg-base-300 transition-colors"
                >
                    <div className="flex items-center gap-1 pr-2">
                        <GripVertical className="w-3 h-3 text-gray-400 opacity-60 shrink-0" />
                        <span>{t('accounts.table.last_used')}</span>
                    </div>
                    {renderResizeHandle('last_used')}
                </th>
            );
        }
        return null;
    };

    if (accounts.length === 0) {
        return (
            <div className="bg-white dark:bg-base-100 rounded-2xl p-12 shadow-sm border border-gray-100 dark:border-base-200 text-center">
                <p className="text-gray-400 mb-2">{t('accounts.empty.title')}</p>
                <p className="text-sm text-gray-400">{t('accounts.empty.desc')}</p>
            </div>
        );
    }

    const accountFamilyMap = useMemo(() => {
        if (propAccountFamilyMap) return propAccountFamilyMap;
        return clusterAccountsByFamily(accounts).accountFamilyMap;
    }, [propAccountFamilyMap, accounts]);

    return (
        <DndContext
            sensors={sensors}
            collisionDetection={closestCenter}
            onDragStart={handleDragStart}
            onDragEnd={handleDragEnd}
        >
            <div className="overflow-x-hidden w-full">
                <table className="w-full table-auto">
                    <thead>
                        <tr className="border-b border-gray-100 dark:border-base-200 bg-gray-50 dark:bg-base-200">
                            <th className="pl-2 py-2 text-left w-8">
                                <span className="sr-only">{t('accounts.drag_to_reorder')}</span>
                            </th>
                            <th className="px-2 py-2 text-left w-10">
                                <input
                                    type="checkbox"
                                    className="checkbox checkbox-sm rounded border-2 border-gray-400 dark:border-gray-500 checked:border-blue-600 checked:bg-blue-600 [--chkbg:theme(colors.blue.600)] [--chkfg:white]"
                                    checked={accounts.length > 0 && selectedIds.size === accounts.length}
                                    onChange={onToggleAll}
                                />
                            </th>
                            {columnOrder.map((colId) => renderColumnHeader(colId))}
                            <th className="px-2 py-1 text-xs font-medium text-gray-500 dark:text-gray-400 uppercase tracking-wider whitespace-nowrap w-[210px] min-w-[205px] bg-gray-50 dark:bg-base-200 text-center">{t('accounts.table.actions')}</th>
                        </tr>
                    </thead>
                    <SortableContext items={accountIds} strategy={verticalListSortingStrategy}>
                        <tbody className="divide-y divide-gray-100 dark:divide-base-200">
                            {accounts.map((account) => {
                                const family = accountFamilyMap.get(account.id);
                                const isFamilyMember = Boolean(family && family.isFamily);
                                const familyMembersInView = isFamilyMember
                                    ? accounts.filter((a) => family!.accountIds.includes(a.id))
                                    : [];
                                const isFirstInFamily = isFamilyMember && familyMembersInView[0]?.id === account.id;
                                const isLastInFamily = isFamilyMember && familyMembersInView[familyMembersInView.length - 1]?.id === account.id;
                                const totalFamilyCount = family ? family.accountIds.length : familyMembersInView.length;

                                return (
                                    <Fragment key={account.id}>
                                        {isFirstInFamily && (
                                            <tr
                                                key={`family-header-${family!.id}`}
                                                className="transition-colors"
                                            >
                                                <td
                                                    colSpan={3 + columnOrder.length}
                                                    className="py-1 px-3 border-t-2 border-l-2 border-r-2 border-dashed"
                                                    style={{
                                                        borderColor: 'var(--color-badge-border)',
                                                        backgroundColor: 'rgba(var(--color-accent-rgb, 147, 233, 190), 0.04)',
                                                    }}
                                                >
                                                    <div className="flex items-center justify-between gap-2">
                                                        <div className="flex items-center gap-2">
                                                            <span
                                                                className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[10px] font-bold bg-white dark:bg-base-100 border shadow-2xs select-none"
                                                                style={{
                                                                    borderColor: 'var(--color-badge-border)',
                                                                    color: 'var(--color-accent)',
                                                                }}
                                                            >
                                                                <Users className="w-3 h-3" style={{ color: 'var(--color-accent)' }} />
                                                                <span>{t('accounts.family_group', 'Family Group')}</span>
                                                                <span
                                                                    className="text-[9px] font-mono px-1 rounded font-semibold"
                                                                    style={{
                                                                        backgroundColor: 'var(--color-badge-bg)',
                                                                        color: 'var(--color-accent)',
                                                                    }}
                                                                >
                                                                    {totalFamilyCount}
                                                                </span>
                                                            </span>
                                                            <span className="text-[10px] text-gray-500 dark:text-gray-400 hidden sm:inline">
                                                                {t('accounts.family_group_desc', 'Accounts sharing the same pooled family quota')}
                                                            </span>
                                                        </div>
                                                    </div>
                                                </td>
                                            </tr>
                                        )}
                                        <SortableAccountRow
                                            key={account.id}
                                            account={account}
                                            selected={selectedIds.has(account.id)}
                                            isRefreshing={refreshingIds.has(account.id)}
                                            isCurrent={account.id === currentAccountId}
                                            isSwitching={account.id === switchingAccountId}
                                            switchingTarget={account.id === switchingAccountId ? switchingTarget : null}
                                            isDragging={account.id === activeId}
                                            onSelect={() => onToggleSelect(account.id)}
                                            onSwitch={(targetIde?: string) => onSwitch(account.id, targetIde)}
                                            onRefresh={() => onRefresh(account.id)}
                                            onViewDevice={() => onViewDevice(account.id)}
                                            onViewDetails={() => onViewDetails(account.id)}
                                            onExport={() => onExport(account.id)}
                                            onDelete={() => onDelete(account.id)}
                                            onToggleProxy={() => onToggleProxy(account.id)}
                                            onWarmup={onWarmup ? () => onWarmup(account.id) : undefined}
                                            onUpdateLabel={onUpdateLabel ? (label: string) => onUpdateLabel(account.id, label) : undefined}
                                            onViewError={() => onViewError(account.id)}
                                            quotaWindow={quotaWindow}
                                            quotaProvider={quotaProvider}
                                            showLastUsed={showLastUsed}
                                            columnOrder={columnOrder}
                                            columnWidths={columnWidths}
                                            autoSort={autoSort}
                                            isFamilyMember={isFamilyMember}
                                            isLastInFamily={isLastInFamily}
                                        />
                                    </Fragment>
                                );
                            })}
                        </tbody>
                    </SortableContext>
                </table>
            </div>

            {/* Drag overlay preview */}
            <DragOverlay>
                {
                    activeAccount ? (
                        <table className="w-full bg-white dark:bg-base-100 shadow-2xl rounded-lg border border-blue-200 dark:border-blue-800">
                            <tbody>
                                <tr className="bg-blue-50 dark:bg-blue-900/30">
                                    <td className="pl-2 py-1 w-8">
                                        <div className="flex items-center justify-center w-6 h-6 text-blue-500">
                                            <GripVertical className="w-4 h-4" />
                                        </div>
                                    </td>
                                    <td className="px-2 py-1 w-10">
                                        <input
                                            type="checkbox"
                                            className="checkbox checkbox-xs rounded border-2"
                                            checked={selectedIds.has(activeAccount.id)}
                                            readOnly
                                        />
                                    </td>
                                    <AccountRowContent
                                        account={activeAccount}
                                        isCurrent={activeAccount.id === currentAccountId}
                                        isRefreshing={refreshingIds.has(activeAccount.id)}
                                        isSwitching={activeAccount.id === switchingAccountId}
                                        switchingTarget={activeAccount.id === switchingAccountId ? switchingTarget : null}
                                        onSwitch={() => { }}
                                        onRefresh={() => { }}
                                        onViewDevice={() => { }}
                                        onViewDetails={() => { }}
                                        onExport={() => { }}
                                        onDelete={() => { }}
                                        onToggleProxy={() => { }}
                                        isDisabled={Boolean(activeAccount.disabled)}
                                        onViewError={() => { }}
                                        quotaWindow={quotaWindow}
                                        quotaProvider={quotaProvider}
                                        showLastUsed={showLastUsed}
                                        columnOrder={columnOrder}
                                        columnWidths={columnWidths}
                                    />
                                </tr>
                            </tbody>
                        </table>
                    ) : null
                }
            </DragOverlay>
        </DndContext>
    );
}

export default AccountTable;
