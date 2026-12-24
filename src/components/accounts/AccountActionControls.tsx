/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { useState, useRef, useEffect } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import {
    RefreshCw,
    Info,
    MoreHorizontal,
    Fingerprint,
    Tag,
    Sparkles,
    ToggleLeft,
    ToggleRight,
    Download,
    Trash2,
    Loader2,
    AppWindow
} from 'lucide-react';
import { invoke } from '@tauri-apps/api/core';
import { open as openDialog } from '@tauri-apps/plugin-dialog';
import { showToast } from '../common/ToastContainer';
import { Account } from '../../types/account';
import { cn } from '../../utils/cn';
import { getAccountExhaustionKind } from '../../utils/quota';
import { useAccountStore } from '../../stores/useAccountStore';
import { useIdeSlotsStore } from '../../stores/useIdeSlotsStore';
import { IsolatedIdeButton } from './IsolatedIdeButton';
import {
    AntigravityPlatformIcon,
    AntigravityIdeIcon,
    AntigravityCliIcon
} from '../common/TargetAppIcons';

interface AccountActionControlsProps {
    account: Account;
    isCurrent: boolean;
    isRefreshing: boolean;
    isSwitching: boolean;
    switchingTarget?: string | null;
    isDisabled: boolean;
    isExhausted?: boolean;
    onSwitch: (targetIde?: string) => void;
    onRefresh: () => void;
    onViewDevice: () => void;
    onViewDetails: () => void;
    onExport: () => void;
    onDelete: () => void;
    onToggleProxy: () => void;
    onWarmup?: () => void;
    onEditLabel?: () => void;
    layout?: 'table' | 'card';
}

export function AccountActionControls({
    account,
    isCurrent,
    isRefreshing,
    isSwitching,
    switchingTarget,
    isDisabled,
    isExhausted = false,
    onSwitch,
    onRefresh,
    onViewDevice,
    onViewDetails,
    onExport,
    onDelete,
    onToggleProxy,
    onWarmup,
    onEditLabel,
    layout = 'table',
}: AccountActionControlsProps) {
    const { t } = useTranslation();
    const { isTargetActiveForAccount, clearActiveCliAccount } = useAccountStore();
    const cooldownUntil = useAccountStore((s) => s.refreshCooldowns[account.id] || 0);
    const [cooldownSecs, setCooldownSecs] = useState<number>(() =>
        cooldownUntil > Date.now() ? Math.ceil((cooldownUntil - Date.now()) / 1000) : 0
    );

    useEffect(() => {
        const update = () => {
            const rem = cooldownUntil > Date.now() ? Math.ceil((cooldownUntil - Date.now()) / 1000) : 0;
            setCooldownSecs(rem);
        };
        update();
        if (cooldownUntil <= Date.now()) return;
        const timer = window.setInterval(update, 1000);
        return () => window.clearInterval(timer);
    }, [cooldownUntil]);
    const getRecentProjectsForAccount = useIdeSlotsStore((s) => s.getRecentProjectsForAccount);
    const hasOwnedIsolatedSlot = useIdeSlotsStore((s) =>
        s.slots.some((slot) => slot.is_running && slot.account_id === account.id)
    );
    const isPlatformActive = isTargetActiveForAccount(account.id, 'platform');
    const isIdeActive = isTargetActiveForAccount(account.id, 'ide');
    const isCliActive = isTargetActiveForAccount(account.id, 'agy');
    const isAnyActive = isPlatformActive || isIdeActive || isCliActive || isCurrent || hasOwnedIsolatedSlot;
    const baseSwitchDisabled = isDisabled || isExhausted || Boolean(account.validation_blocked);
    const isPlatformBusy = isSwitching && (switchingTarget === 'platform' || !switchingTarget);
    const isIdeBusy = isSwitching && switchingTarget === 'ide';
    const isCliBusy = isSwitching && switchingTarget === 'agy';
    const isPlatformDisabled = baseSwitchDisabled || isPlatformBusy;
    const isIdeDisabled = baseSwitchDisabled || isIdeBusy;
    const isCliDisabled = (baseSwitchDisabled || isCliBusy) && !isCliActive;

    const getSwitchTooltip = (target: 'platform' | 'ide' | 'agy', isActive: boolean) => {
        if (account.validation_blocked) {
            return t('accounts.validation_blocked_switch_tooltip', 'Account requires Google identity verification. Switching is disabled until resolved.');
        }
        if (isDisabled) return t('accounts.disabled_tooltip');
        if (isExhausted) {
            return getAccountExhaustionKind(account) === 'five_hour'
                ? t('dashboard.velocity_gauge.session_exhausted_title', '5-Hour Session Quota Exhausted (0% Remaining)')
                : t('accounts.exhausted_tooltip', 'Weekly and 5-hour quotas are exhausted. Waiting for cycle reset.');
        }
        let baseLabel = '';
        if (isActive) {
            if (target === 'platform') baseLabel = t('accounts.platform_active', 'Antigravity Platform (Active)');
            else if (target === 'ide') baseLabel = t('accounts.ide_active', 'Antigravity IDE (Active)');
            else baseLabel = t('accounts.cli_active', 'Antigravity CLI (Active) — Click to turn off');
        } else if (target === 'platform') {
            baseLabel = t('accounts.switch_to_platform', 'Switch to Antigravity Platform');
        } else if (target === 'ide') {
            baseLabel = t('accounts.switch_to_ide', 'Switch to Antigravity IDE');
        } else {
            baseLabel = t('accounts.switch_to_agy', 'Switch to Antigravity CLI (agy)');
        }

        const recent = getRecentProjectsForAccount(account.email, target, 5);
        if (recent.length === 0) return baseLabel;
        const lines = recent.map((p) => `• ${p.project_name}`).join('\n');
        return `${baseLabel}\n${t('accounts.recent_projects', 'Recent Projects')}:\n${lines}`;
    };

    const [isMenuOpen, setIsMenuOpen] = useState(false);
    const menuButtonRef = useRef<HTMLButtonElement>(null);
    const [menuPos, setMenuPos] = useState<{
        top?: number;
        bottom?: number;
        right: number;
        openUpward: boolean;
    }>({ right: 0, openUpward: false });

    // Calculate fixed menu position on open (with smart vertical flip)
    const handleToggleMenu = (e: React.MouseEvent) => {
        e.stopPropagation();
        if (isMenuOpen) {
            setIsMenuOpen(false);
            return;
        }

        if (menuButtonRef.current) {
            const rect = menuButtonRef.current.getBoundingClientRect();
            const right = Math.max(8, window.innerWidth - rect.right);
            const spaceBelow = window.innerHeight - rect.bottom;
            const spaceAbove = rect.top;
            const ESTIMATED_MENU_HEIGHT = 300;

            // Open upward if space below is insufficient and there is more room above
            const openUpward = spaceBelow < ESTIMATED_MENU_HEIGHT && spaceAbove > spaceBelow;

            if (openUpward) {
                const bottom = Math.max(8, window.innerHeight - rect.top + 6);
                setMenuPos({ bottom, right, openUpward: true });
            } else {
                const top = Math.max(8, rect.bottom + 6);
                setMenuPos({ top, right, openUpward: false });
            }
            setIsMenuOpen(true);
        }
    };

    // Close on outside click, window resize or scroll
    useEffect(() => {
        if (!isMenuOpen) return;

        const handleClose = () => setIsMenuOpen(false);
        window.addEventListener('click', handleClose);
        window.addEventListener('resize', handleClose);
        window.addEventListener('scroll', handleClose, true);

        return () => {
            window.removeEventListener('click', handleClose);
            window.removeEventListener('resize', handleClose);
            window.removeEventListener('scroll', handleClose, true);
        };
    }, [isMenuOpen]);

    const isCard = layout === 'card';

    return (
        <div 
            className={cn(
                "flex items-center gap-1",
                isCard ? "w-full justify-between pt-2 border-t border-slate-100 dark:border-slate-800/80" : "justify-center"
            )}
            onClick={(e) => e.stopPropagation()}
        >
            {/* Primary Target Switch Hub */}
            <div 
                className={cn(
                    "flex items-center shrink-0 rounded-xl p-0.5 border shadow-sm transition-all gap-0.5",
                    account.validation_blocked
                        ? "bg-amber-500/10 dark:bg-amber-500/15 border-amber-500/40 shadow-amber-500/10"
                        : isAnyActive
                            ? "border"
                            : isExhausted
                                ? "bg-slate-200/50 dark:bg-slate-800/40 border-slate-300/60 dark:border-slate-700/40 opacity-70"
                                : "bg-slate-100/80 dark:bg-slate-800/60 border-slate-200/80 dark:border-slate-700/60"
                )}
                style={isAnyActive && !account.validation_blocked ? {
                    backgroundColor: 'rgba(var(--color-accent-rgb), 0.08)',
                    borderColor: 'var(--color-badge-border)',
                    boxShadow: '0 0 12px var(--color-accent-glow)',
                } : undefined}
            >
                {/* Switch Target 1: Antigravity Platform */}
                <button
                    type="button"
                    className={cn(
                        "p-1 shrink-0 rounded-lg transition-all relative group/btn",
                        isPlatformDisabled
                            ? "opacity-50 cursor-not-allowed"
                            : isPlatformActive
                                ? "border font-bold"
                                : "hover:bg-white dark:hover:bg-slate-700 hover:shadow-sm text-slate-600 dark:text-slate-300 hover:text-indigo-600 dark:hover:text-indigo-400"
                    )}
                    style={isPlatformActive && !isPlatformDisabled ? {
                        backgroundColor: 'rgba(var(--color-accent-rgb), 0.18)',
                        borderColor: 'var(--color-badge-border)',
                        boxShadow: '0 0 10px var(--color-accent-glow)',
                        color: 'var(--color-accent)',
                    } : undefined}
                    onClick={() => onSwitch('platform')}
                    disabled={isPlatformDisabled}
                    title={getSwitchTooltip('platform', isPlatformActive)}
                >
                    {isPlatformActive && (
                        <span className="absolute -top-0.5 -right-0.5 flex h-2 w-2 z-10 pointer-events-none">
                            <span className="animate-ping absolute inline-flex h-full w-full rounded-full opacity-80" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                            <span className="relative inline-flex rounded-full h-2 w-2 ring-1 ring-white dark:ring-slate-900" style={{ backgroundColor: 'var(--color-accent)', boxShadow: '0 0 6px var(--color-accent)' }}></span>
                        </span>
                    )}
                    {isPlatformBusy ? (
                        <Loader2 className="w-3.5 h-3.5 animate-spin text-indigo-500" />
                    ) : (
                        <AntigravityPlatformIcon className="w-3.5 h-3.5 group-hover/btn:scale-110 transition-transform" />
                    )}
                </button>

                {/* IDE Group: Main IDE + Isolated IDE Slot */}
                <div className="flex items-center gap-0.5 rounded-lg border border-dashed border-slate-400/50 dark:border-slate-500/50 p-0.5">
                    {/* Switch Target 2: Antigravity IDE */}
                    <button
                        type="button"
                        className={cn(
                            "p-1 shrink-0 rounded-lg transition-all relative group/btn",
                            isIdeDisabled
                                ? "opacity-50 cursor-not-allowed"
                                : isIdeActive
                                    ? "border font-bold"
                                    : "hover:bg-white dark:hover:bg-slate-700 hover:shadow-sm text-slate-600 dark:text-slate-300 hover:text-sky-600 dark:hover:text-sky-400"
                        )}
                        style={isIdeActive && !isIdeDisabled ? {
                            backgroundColor: 'rgba(var(--color-accent-rgb), 0.18)',
                            borderColor: 'var(--color-badge-border)',
                            boxShadow: '0 0 10px var(--color-accent-glow)',
                            color: 'var(--color-accent)',
                        } : undefined}
                        onClick={() => onSwitch('ide')}
                        disabled={isIdeDisabled}
                        title={getSwitchTooltip('ide', isIdeActive)}
                    >
                        {isIdeActive && (
                            <span className="absolute -top-0.5 -right-0.5 flex h-2 w-2 z-10 pointer-events-none">
                                <span className="animate-ping absolute inline-flex h-full w-full rounded-full opacity-80" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                                <span className="relative inline-flex rounded-full h-2 w-2 ring-1 ring-white dark:ring-slate-900" style={{ backgroundColor: 'var(--color-accent)', boxShadow: '0 0 6px var(--color-accent)' }}></span>
                            </span>
                        )}
                        {isIdeBusy ? (
                            <Loader2 className="w-3.5 h-3.5 animate-spin text-sky-500" />
                        ) : (
                            <AntigravityIdeIcon className="w-3.5 h-3.5 group-hover/btn:scale-110 transition-transform" />
                        )}
                    </button>

                    {/* Switch Target 3: Isolated IDE Slot (adjacent to IDE) */}
                    <IsolatedIdeButton
                        account={account}
                        disabled={baseSwitchDisabled}
                        layout={layout}
                    />
                </div>

                {/* Switch Target 4: Antigravity CLI (agy) */}
                <button
                    type="button"
                    className={cn(
                        "p-1 shrink-0 rounded-lg transition-all relative group/btn",
                        isCliDisabled
                            ? "opacity-50 cursor-not-allowed"
                            : isCliActive
                                ? "border font-bold"
                                : "hover:bg-white dark:hover:bg-slate-700 hover:shadow-sm text-slate-600 dark:text-slate-300 hover:text-emerald-600 dark:hover:text-emerald-400"
                    )}
                    style={isCliActive ? {
                        backgroundColor: 'rgba(var(--color-accent-rgb), 0.18)',
                        borderColor: 'var(--color-badge-border)',
                        boxShadow: '0 0 10px var(--color-accent-glow)',
                        color: 'var(--color-accent)',
                    } : undefined}
                    onClick={async () => {
                        if (isCliActive) {
                            try {
                                await clearActiveCliAccount();
                                showToast(t('accounts.cli_deactivated', 'Antigravity CLI turned off'), 'info');
                            } catch (err) {
                                showToast(`${t('common.error', 'Error')}: ${err}`, 'error');
                            }
                            return;
                        }
                        onSwitch('agy');
                    }}
                    disabled={isCliDisabled}
                    title={getSwitchTooltip('agy', isCliActive)}
                >
                    {isCliActive && (
                        <span className="absolute -top-0.5 -right-0.5 flex h-2 w-2 z-10 pointer-events-none">
                            <span className="animate-ping absolute inline-flex h-full w-full rounded-full opacity-80" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                            <span className="relative inline-flex rounded-full h-2 w-2 ring-1 ring-white dark:ring-slate-900" style={{ backgroundColor: 'var(--color-accent)', boxShadow: '0 0 6px var(--color-accent)' }}></span>
                        </span>
                    )}
                    {isCliBusy ? (
                        <Loader2 className="w-3.5 h-3.5 animate-spin text-emerald-500" />
                    ) : (
                        <AntigravityCliIcon className="w-3.5 h-3.5 group-hover/btn:scale-110 transition-transform" />
                    )}
                </button>
            </div>

            {/* Quick Actions Group */}
            <div className="flex items-center shrink-0 gap-1">
                {/* Refresh Quota Button */}
                <button
                    type="button"
                    className={cn(
                        "relative p-1 shrink-0 rounded-lg text-slate-500 dark:text-slate-400 hover:text-emerald-600 dark:hover:text-emerald-400 hover:bg-emerald-50 dark:hover:bg-emerald-950/40 border border-transparent hover:border-emerald-200 dark:hover:border-emerald-800/50 transition-all disabled:opacity-50 disabled:cursor-not-allowed",
                        isRefreshing && "text-emerald-600 bg-emerald-50 dark:bg-emerald-950/40 border-emerald-200 dark:border-emerald-800/50",
                        cooldownSecs > 0 && "text-amber-600 dark:text-amber-400"
                    )}
                    onClick={onRefresh}
                    disabled={isRefreshing || isDisabled || cooldownSecs > 0}
                    title={
                        cooldownSecs > 0
                            ? t('accounts.refresh_cooldown_tooltip', `Safety cooldown: wait ${cooldownSecs}s before refreshing again`)
                            : isDisabled
                                ? t('accounts.disabled_tooltip')
                                : isRefreshing
                                    ? t('common.refreshing')
                                    : t('common.refresh')
                    }
                >
                    <RefreshCw className={cn("w-3.5 h-3.5", isRefreshing && "animate-spin text-emerald-500")} />
                    {cooldownSecs > 0 && (
                        <span className="absolute -top-1.5 -right-1.5 px-1 rounded-full bg-amber-500 text-white text-[8px] font-bold leading-tight shadow-sm">
                            {cooldownSecs}s
                        </span>
                    )}
                </button>

                {/* Quota Details Modal Button */}
                <button
                    type="button"
                    className="p-1 shrink-0 rounded-lg text-slate-500 dark:text-slate-400 hover:text-cyan-600 dark:hover:text-cyan-400 hover:bg-cyan-50 dark:hover:bg-cyan-950/40 border border-transparent hover:border-cyan-200 dark:hover:border-cyan-800/50 transition-all"
                    onClick={onViewDetails}
                    title={t('common.details')}
                >
                    <Info className="w-3.5 h-3.5" />
                </button>

                {/* More Options Dropdown Trigger */}
                <button
                    ref={menuButtonRef}
                    type="button"
                    className={cn(
                        "p-1 shrink-0 rounded-lg text-slate-500 dark:text-slate-400 hover:text-slate-900 dark:hover:text-slate-100 hover:bg-slate-100 dark:hover:bg-slate-800 transition-all",
                        isMenuOpen && "bg-slate-200 dark:bg-slate-700 text-slate-900 dark:text-slate-100"
                    )}
                    onClick={handleToggleMenu}
                    title={t('common.more_actions', 'More Actions')}
                >
                    <MoreHorizontal className="w-3.5 h-3.5" />
                </button>
            </div>

            {/* Portal Dropdown Menu */}
            {isMenuOpen && createPortal(
                <div
                    style={{
                        position: 'fixed',
                        ...(menuPos.top !== undefined ? { top: `${menuPos.top}px` } : {}),
                        ...(menuPos.bottom !== undefined ? { bottom: `${menuPos.bottom}px` } : {}),
                        right: `${menuPos.right}px`,
                        zIndex: 9999,
                        maxHeight: 'calc(100vh - 24px)',
                    }}
                    className={cn(
                        "w-56 rounded-2xl bg-white/95 dark:bg-[#0c121e]/95 backdrop-blur-xl border border-slate-200 dark:border-slate-800 shadow-2xl p-1.5 duration-150 select-none overflow-y-auto",
                        menuPos.openUpward
                            ? "origin-bottom-right animate-in fade-in zoom-in-95"
                            : "origin-top-right animate-in fade-in zoom-in-95"
                    )}
                    onClick={(e) => e.stopPropagation()}
                >
                    {/* Header */}
                    <div className="px-2.5 py-1.5 text-[11px] font-semibold text-slate-400 dark:text-slate-500 border-b border-slate-100 dark:border-slate-800/80 mb-1">
                        {t('common.account_options', 'Account Options')}
                    </div>

                    {/* Menu Item: Open Project in Isolated IDE Slot */}
                    <button
                        type="button"
                        className="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-xs font-medium text-slate-700 dark:text-slate-300 hover:bg-slate-100 dark:hover:bg-slate-800/70 transition-colors text-left"
                        disabled={baseSwitchDisabled}
                        onClick={async () => {
                            setIsMenuOpen(false);
                            try {
                                const selected = await openDialog({
                                    directory: true,
                                    multiple: false,
                                    title: t('accounts.select_project_folder', 'Select Project Folder for Isolated IDE'),
                                });
                                if (typeof selected === 'string' && selected) {
                                    const slotInfo = await invoke<{ slot_id: string; project_name?: string }>('launch_isolated_ide_slot', {
                                        accountId: account.id,
                                        slotId: null,
                                        projectPath: selected,
                                    });
                                    showToast(
                                        t('accounts.isolated_slot_launched', `Launched ${slotInfo.slot_id} (${account.email})`),
                                        'success'
                                    );
                                }
                            } catch (err) {
                                showToast(`${t('common.error', 'Error')}: ${err}`, 'error');
                            }
                        }}
                    >
                        <AppWindow className="w-4 h-4" style={{ color: 'var(--color-accent)' }} />
                        <span>{t('accounts.open_project_isolated', 'Open Project in Isolated IDE')}</span>
                    </button>

                    {/* Menu Item: Device Fingerprint */}
                    <button
                        type="button"
                        className="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-xs font-medium text-slate-700 dark:text-slate-300 hover:bg-indigo-50 dark:hover:bg-indigo-950/40 hover:text-indigo-600 dark:hover:text-indigo-400 transition-colors text-left"
                        onClick={() => {
                            setIsMenuOpen(false);
                            onViewDevice();
                        }}
                    >
                        <Fingerprint className="w-4 h-4 text-indigo-500" />
                        <span>{t('accounts.device_fingerprint', 'Device Fingerprint')}</span>
                    </button>

                    {/* Menu Item: Edit Label */}
                    {onEditLabel && (
                        <button
                            type="button"
                            className="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-xs font-medium text-slate-700 dark:text-slate-300 hover:bg-amber-50 dark:hover:bg-amber-950/40 hover:text-amber-600 dark:hover:text-amber-400 transition-colors text-left"
                            onClick={() => {
                                setIsMenuOpen(false);
                                onEditLabel();
                            }}
                        >
                            <Tag className="w-4 h-4 text-amber-500" />
                            <span>{t('accounts.edit_label', 'Edit Custom Label')}</span>
                        </button>
                    )}

                    {/* Menu Item: Warmup */}
                    {onWarmup && (
                        <button
                            type="button"
                            className={cn(
                                "w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-xs font-medium transition-colors text-left",
                                (isRefreshing || isDisabled)
                                    ? "opacity-50 cursor-not-allowed text-slate-400"
                                    : "text-slate-700 dark:text-slate-300 hover:bg-orange-50 dark:hover:bg-orange-950/40 hover:text-orange-600 dark:hover:text-orange-400"
                            )}
                            onClick={() => {
                                setIsMenuOpen(false);
                                onWarmup();
                            }}
                            disabled={isRefreshing || isDisabled}
                        >
                            <Sparkles className="w-4 h-4 text-orange-500" />
                            <span>{t('accounts.warmup_this', 'Pre-warm Account')}</span>
                        </button>
                    )}

                    {/* Menu Item: Toggle Proxy Pool */}
                    <button
                        type="button"
                        className="w-full flex items-center justify-between px-2.5 py-2 rounded-xl text-xs font-medium text-slate-700 dark:text-slate-300 hover:bg-cyan-50 dark:hover:bg-cyan-950/40 hover:text-cyan-600 dark:hover:text-cyan-400 transition-colors text-left"
                        onClick={() => {
                            setIsMenuOpen(false);
                            onToggleProxy();
                        }}
                    >
                        <div className="flex items-center gap-2.5">
                            {account.proxy_disabled ? (
                                <ToggleLeft className="w-4 h-4 text-slate-400" />
                            ) : (
                                <ToggleRight className="w-4 h-4 text-emerald-500" />
                            )}
                            <span>{account.proxy_disabled ? t('accounts.enable_proxy', 'Enable in Proxy Pool') : t('accounts.disable_proxy', 'Disable in Proxy Pool')}</span>
                        </div>
                        <span className={cn(
                            "text-[10px] px-1.5 py-0.5 rounded-md font-semibold",
                            account.proxy_disabled
                                ? "bg-slate-100 dark:bg-slate-800 text-slate-500"
                                : "bg-emerald-500/10 text-emerald-600 dark:text-emerald-400"
                        )}>
                            {account.proxy_disabled ? t('common.off', 'OFF') : t('common.on', 'ON')}
                        </span>
                    </button>

                    {/* Menu Item: Export Account */}
                    <button
                        type="button"
                        className="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-xs font-medium text-slate-700 dark:text-slate-300 hover:bg-sky-50 dark:hover:bg-sky-950/40 hover:text-sky-600 dark:hover:text-sky-400 transition-colors text-left"
                        onClick={() => {
                            setIsMenuOpen(false);
                            onExport();
                        }}
                    >
                        <Download className="w-4 h-4 text-sky-500" />
                        <span>{t('common.export', 'Export JSON')}</span>
                    </button>

                    {/* Danger Zone Divider */}
                    <div className="my-1 border-t border-slate-100 dark:border-slate-800/80" />

                    {/* Menu Item: Delete Account */}
                    <button
                        type="button"
                        className="w-full flex items-center gap-2.5 px-2.5 py-2 rounded-xl text-xs font-semibold text-rose-600 dark:text-rose-400 hover:bg-rose-50 dark:hover:bg-rose-950/40 transition-colors text-left"
                        onClick={() => {
                            setIsMenuOpen(false);
                            onDelete();
                        }}
                    >
                        <Trash2 className="w-4 h-4 text-rose-500" />
                        <span>{t('common.delete', 'Delete Account')}</span>
                    </button>
                </div>,
                document.body
            )}
        </div>
    );
}
