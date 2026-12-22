/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { useState, useRef, useEffect } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { FolderPlus, ArrowRightLeft, X } from 'lucide-react';
import { AntigravityIdeIcon } from '../common/TargetAppIcons';
import { Account } from '../../types/account';
import { cn } from '../../utils/cn';
import { useIdeSlotsStore } from '../../stores/useIdeSlotsStore';
import { IsolatedProjectPickerModal } from './IsolatedProjectPickerModal';

interface IsolatedIdeButtonProps {
    account: Account;
    disabled?: boolean;
    layout?: 'table' | 'card';
}

export function IsolatedIdeButton({
    account,
    disabled = false,
}: IsolatedIdeButtonProps) {
    const { t } = useTranslation();
    const { slots, switchSlotAccount, closeSlot } = useIdeSlotsStore();

    const runningSlots = slots.filter((s) => s.is_running);
    const ownedSlots = runningSlots.filter((s) => s.account_id === account.id);
    const hasOwned = ownedSlots.length > 0;

    const [isOpen, setIsOpen] = useState(false);
    const [isPickerOpen, setIsPickerOpen] = useState(false);
    const btnRef = useRef<HTMLButtonElement>(null);
    const [pos, setPos] = useState<{ top?: number; bottom?: number; right: number }>({ right: 0 });

    useEffect(() => {
        if (!isOpen) return;
        const close = () => setIsOpen(false);
        window.addEventListener('click', close);
        window.addEventListener('resize', close);
        window.addEventListener('scroll', close, true);
        return () => {
            window.removeEventListener('click', close);
            window.removeEventListener('resize', close);
            window.removeEventListener('scroll', close, true);
        };
    }, [isOpen]);

    const handleClick = (e: React.MouseEvent) => {
        e.stopPropagation();
        if (disabled) return;

        // If no slots are currently running, 1-click opens the recent projects & folder picker modal
        if (runningSlots.length === 0) {
            setIsPickerOpen(true);
            return;
        }

        if (isOpen) {
            setIsOpen(false);
            return;
        }

        if (btnRef.current) {
            const rect = btnRef.current.getBoundingClientRect();
            const right = Math.max(8, window.innerWidth - rect.right);
            const spaceBelow = window.innerHeight - rect.bottom;
            const spaceAbove = rect.top;
            if (spaceBelow < 240 && spaceAbove > spaceBelow) {
                setPos({ bottom: Math.max(8, window.innerHeight - rect.top + 6), right });
            } else {
                setPos({ top: Math.max(8, rect.bottom + 6), right });
            }
            setIsOpen(true);
        }
    };

    const shortSlotTag = ownedSlots.map((s) => s.slot_id.replace('slot_', 'S')).join(',');

    return (
        <>
            <button
                ref={btnRef}
                type="button"
                disabled={disabled}
                onClick={handleClick}
                title={
                    hasOwned
                        ? t('accounts.isolated_active_tooltip', `Isolated IDE Active (${shortSlotTag}) — Click to switch or launch`)
                        : t('accounts.open_project_isolated', 'Open Project in Isolated IDE')
                }
                className={cn(
                    'relative inline-flex items-center gap-1 shrink-0 rounded-lg p-1 border border-dashed transition-all cursor-pointer group/btn',
                    disabled
                        ? 'opacity-50 cursor-not-allowed border-slate-400/30 text-slate-500 dark:text-slate-400'
                        : hasOwned
                            ? 'font-bold'
                            : 'hover:shadow-sm'
                )}
                style={!disabled ? {
                    backgroundColor: hasOwned
                        ? 'rgba(var(--color-accent-rgb), 0.18)'
                        : 'rgba(var(--color-accent-rgb), 0.08)',
                    borderColor: hasOwned
                        ? 'var(--color-accent)'
                        : 'var(--color-badge-border)',
                    color: 'var(--color-accent)',
                    boxShadow: hasOwned ? '0 0 10px var(--color-accent-glow)' : undefined,
                } : undefined}
            >
                {hasOwned && !disabled && (
                    <span className="absolute -top-0.5 -right-0.5 flex h-2 w-2 z-10 pointer-events-none">
                        <span className="animate-ping absolute inline-flex h-full w-full rounded-full opacity-80" style={{ backgroundColor: 'var(--color-accent)' }}></span>
                        <span className="relative inline-flex rounded-full h-2 w-2 ring-1 ring-white dark:ring-slate-900" style={{ backgroundColor: 'var(--color-accent)', boxShadow: '0 0 6px var(--color-accent)' }}></span>
                    </span>
                )}
                <AntigravityIdeIcon className="w-3.5 h-3.5 shrink-0 grayscale brightness-125 contrast-110 opacity-90 group-hover/btn:scale-110 group-hover/btn:opacity-100 transition-all" />
                {hasOwned && (
                    <span className="text-[9px] font-bold leading-none px-0.5">
                        {shortSlotTag}
                    </span>
                )}
            </button>

            {isOpen && createPortal(
                <div
                    style={{
                        position: 'fixed',
                        ...(pos.top !== undefined ? { top: `${pos.top}px` } : {}),
                        ...(pos.bottom !== undefined ? { bottom: `${pos.bottom}px` } : {}),
                        right: `${pos.right}px`,
                        zIndex: 9999,
                    }}
                    className="w-72 rounded-2xl bg-white/95 dark:bg-[#0c121e]/95 backdrop-blur-xl border border-slate-200 dark:border-slate-800 shadow-2xl p-2 select-none animate-in fade-in zoom-in-95 duration-150"
                    onClick={(e) => e.stopPropagation()}
                >
                    <div className="px-2 py-1.5 text-[11px] font-semibold text-slate-400 dark:text-slate-500 border-b border-slate-100 dark:border-slate-800/80 mb-1.5 flex items-center justify-between">
                        <span>{t('accounts.isolated_ide_slots', 'Isolated IDE Slots')}</span>
                        <span className="font-mono text-[10px] truncate max-w-[130px]">{account.email.split('@')[0]}</span>
                    </div>

                    <button
                        type="button"
                        onClick={() => {
                            setIsOpen(false);
                            setIsPickerOpen(true);
                        }}
                        className="w-full flex items-center gap-2 px-2.5 py-2 rounded-xl text-xs font-semibold transition-colors text-left cursor-pointer mb-1.5"
                        style={{
                            backgroundColor: 'var(--color-badge-bg)',
                            color: 'var(--color-accent)',
                        }}
                    >
                        <FolderPlus className="w-4 h-4 shrink-0" />
                        <span>{t('accounts.open_new_isolated', 'Open New Project in Isolated Slot')}</span>
                    </button>

                    <div className="px-2 py-1 text-[10px] font-semibold uppercase tracking-wider text-slate-400 dark:text-slate-500">
                        {t('accounts.running_slots_move', 'Running Slots (Move to this account)')}
                    </div>

                    <div className="space-y-1 max-h-48 overflow-y-auto">
                        {runningSlots.map((slot) => {
                            const isHere = slot.account_id === account.id;
                            const slotShort = slot.slot_id.replace('slot_', 'Slot ');
                            return (
                                <div
                                    key={slot.slot_id}
                                    className="flex items-center justify-between gap-1.5 px-2 py-1.5 rounded-xl border border-slate-100 dark:border-slate-800/70 bg-slate-50/70 dark:bg-slate-900/50"
                                >
                                    <button
                                        type="button"
                                        disabled={isHere}
                                        onClick={async () => {
                                            setIsOpen(false);
                                            await switchSlotAccount(slot.slot_id, account.id);
                                        }}
                                        className={cn(
                                            'flex-1 min-w-0 flex items-center gap-2 text-left text-xs transition-colors',
                                            isHere
                                                ? 'opacity-75 cursor-default'
                                                : 'hover:opacity-90 cursor-pointer'
                                        )}
                                    >
                                        <ArrowRightLeft
                                            className="w-3.5 h-3.5 shrink-0"
                                            style={{ color: 'var(--color-accent)' }}
                                        />
                                        <div className="min-w-0 flex-1">
                                            <div className="font-semibold text-slate-800 dark:text-slate-200 truncate">
                                                {slotShort} · {slot.project_name || t('accounts.untitled_project', 'Workspace')}
                                            </div>
                                            <div className="text-[10px] text-slate-500 dark:text-slate-400 truncate">
                                                {isHere
                                                    ? t('accounts.currently_on_this', 'Active on this account')
                                                    : `${slot.email.split('@')[0]} → ${account.email.split('@')[0]}`}
                                            </div>
                                        </div>
                                    </button>
                                    <button
                                        type="button"
                                        title={t('accounts.close_slot', 'Close Slot')}
                                        onClick={async () => {
                                            await closeSlot(slot.slot_id);
                                        }}
                                        className="p-1 rounded-lg text-slate-400 hover:text-rose-500 hover:bg-rose-500/10 transition-colors cursor-pointer shrink-0"
                                    >
                                        <X className="w-3.5 h-3.5" />
                                    </button>
                                </div>
                            );
                        })}
                    </div>
                </div>,
                document.body
            )}

            <IsolatedProjectPickerModal
                isOpen={isPickerOpen}
                account={account}
                onClose={() => setIsPickerOpen(false)}
            />
        </>
    );
}
