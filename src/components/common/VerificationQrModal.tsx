/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import React, { useState, useEffect, useCallback } from 'react';
import { useTranslation } from 'react-i18next';
import { QRCode } from 'antd';
import {
    QrCode,
    X,
    ExternalLink,
    Copy,
    BookOpen,
    Smartphone,
    RefreshCw,
    CheckCircle2,
    AlertTriangle,
    Video,
    MessageSquare,
    ShieldAlert
} from 'lucide-react';
import { openVerificationGuide, openExternalUrl } from '../../utils/guideOpener';
import { resolveFreshValidationUrl } from '../../utils/validationUrlResolver';
import { detectVerificationKind, VerificationKind } from '../../utils/errorClassifier';
import { copyToClipboard } from '../../utils/clipboard';
import { useAccountStore } from '../../stores/useAccountStore';
import { showToast } from './ToastContainer';

interface QrModalDetail {
    email: string;
    url: string;
    accountId?: string;
}

export const VerificationQrModal: React.FC = () => {
    const { t } = useTranslation();
    const [isOpen, setIsOpen] = useState<boolean>(false);
    const [modalData, setModalData] = useState<QrModalDetail | null>(null);
    const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
    const [isFreshLink, setIsFreshLink] = useState<boolean>(false);
    const [refreshError, setRefreshError] = useState<string | null>(null);

    const refreshVerificationUrl = useCallback(async (accountId: string, silent = false, fallbackUrl?: string | null) => {
        setIsRefreshing(true);
        setRefreshError(null);
        try {
            const account = useAccountStore.getState().accounts.find((a) => a.id === accountId);
            const res = await resolveFreshValidationUrl(
                { id: accountId, validation_blocked_until: account?.validation_blocked_until },
                fallbackUrl ?? null,
                { force: !silent }
            );
            if (res.status === 'healthy') {
                showToast(
                    t('accounts.verification_cleared', 'Account verified and unlocked!'),
                    'success'
                );
                setIsOpen(false);
                return;
            }
            if (res.status === 'ready' && res.url) {
                setModalData((prev) => (prev ? { ...prev, url: res.url! } : prev));
                setIsFreshLink(true);
                if (!silent) {
                    showToast(
                        t('accounts.validation_url_refreshed', 'Fresh verification link fetched'),
                        'success'
                    );
                }
            } else if (!silent) {
                setRefreshError(
                    res.error || t('accounts.validation_url_refresh_empty', 'No new link returned by Google. Try Method 2 below.')
                );
            }
        } catch (err: any) {
            if (!silent) {
                setRefreshError(
                    err?.message || t('accounts.validation_url_refresh_failed', 'Failed to refresh verification link')
                );
            }
        } finally {
            setIsRefreshing(false);
        }
    }, [t]);

    useEffect(() => {
        const handleOpen = (e: Event) => {
            const customEvent = e as CustomEvent<QrModalDetail>;
            if (customEvent.detail?.url) {
                setModalData(customEvent.detail);
                setIsFreshLink(false);
                setRefreshError(null);
                setIsOpen(true);
                if (customEvent.detail.accountId) {
                    void refreshVerificationUrl(customEvent.detail.accountId, true, customEvent.detail.url);
                }
            }
        };

        window.addEventListener('open-verification-qr', handleOpen);

        const handleKeyDown = (e: KeyboardEvent) => {
            if (e.key === 'Escape' && isOpen) {
                setIsOpen(false);
            }
        };
        window.addEventListener('keydown', handleKeyDown);

        return () => {
            window.removeEventListener('open-verification-qr', handleOpen);
            window.removeEventListener('keydown', handleKeyDown);
        };
    }, [isOpen, refreshVerificationUrl]);

    if (!isOpen || !modalData) return null;

    const verificationKind: VerificationKind = detectVerificationKind(modalData.url);

    const verificationMeta: Record<VerificationKind, { label: string; hint: string; icon: React.ReactNode }> = {
        video_selfie: {
            label: t('accounts.verify_type_video_selfie', 'Video / Selfie or QR Device Verification'),
            hint: t(
                'accounts.verify_hint_video_selfie',
                'Google requires scanning this QR code with a phone or recording a short selfie video. Sign in to this Google account in your browser first; if "Your session ended" appears, click Refresh Link.'
            ),
            icon: <Video className="w-3.5 h-3.5" />,
        },
        phone_sms: {
            label: t('accounts.verify_type_phone_sms', 'Phone / SMS Verification'),
            hint: t(
                'accounts.verify_hint_phone_sms',
                'Google requires phone number / SMS verification. Open in browser or scan QR; if SMS fails, use Method 2 (Cloud Shell Guide) below.'
            ),
            icon: <MessageSquare className="w-3.5 h-3.5" />,
        },
        captcha_challenge: {
            label: t('accounts.verify_type_captcha', 'Security / Captcha Challenge'),
            hint: t(
                'accounts.verify_hint_captcha',
                'Google flagged unusual activity and requires a browser/captcha check. Sign in to this account first and open in browser.'
            ),
            icon: <ShieldAlert className="w-3.5 h-3.5" />,
        },
        tos_appeal: {
            label: t('accounts.verify_type_appeal', 'Account Appeal Required'),
            hint: t(
                'accounts.verify_hint_appeal',
                'This account requires submitting a Google Terms of Service appeal form.'
            ),
            icon: <AlertTriangle className="w-3.5 h-3.5" />,
        },
        generic: {
            label: t('accounts.verify_type_generic', 'Identity Verification Required'),
            hint: t(
                'accounts.scan_with_phone_session_hint',
                'Sign in to this Google account in your browser first. Links expire quickly — if you see "Your session ended", click Refresh Link or use Method 2.'
            ),
            icon: <Smartphone className="w-3.5 h-3.5" />,
        },
    };
    const activeMeta = verificationMeta[verificationKind];

    const handleCopy = () => {
        copyToClipboard(modalData.url);
        showToast(t('accounts.validation_url_copied', 'Verification link copied to clipboard'), 'success');
    };

    const handleSwitchToMethod2 = () => {
        setIsOpen(false);
        openVerificationGuide();
    };

    return (
        <div className="fixed inset-0 z-[9999] flex items-center justify-center p-3 sm:p-4 animate-fadeIn">
            {/* Backdrop */}
            <div
                className="fixed inset-0 bg-black/60 backdrop-blur-sm transition-opacity"
                onClick={() => setIsOpen(false)}
            />

            {/* Modal Container */}
            <div className="relative flex flex-col bg-white dark:bg-[#12141a] border border-gray-200 dark:border-gray-800 shadow-2xl rounded-2xl overflow-hidden z-10 w-full max-w-md transition-all duration-300">
                {/* Header */}
                <div
                    className="flex items-center justify-between px-5 py-4 border-b border-gray-200 dark:border-gray-800"
                    style={{ background: 'linear-gradient(to right, var(--color-badge-bg), transparent)' }}
                >
                    <div className="flex items-center gap-2.5 min-w-0">
                        <div
                            className="p-2 rounded-xl shrink-0 border"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                borderColor: 'var(--color-badge-border)',
                                color: 'var(--color-accent)',
                            }}
                        >
                            <QrCode className="w-5 h-5" />
                        </div>
                        <div className="min-w-0">
                            <div className="flex items-center gap-1.5 flex-wrap">
                                <h3 className="text-sm font-bold text-gray-900 dark:text-gray-100 truncate">
                                    {t('accounts.verification_method_1_title', 'Method 1: Scan with Phone (QR Code)')}
                                </h3>
                            </div>
                            <p className="text-[11px] text-gray-500 dark:text-gray-400 truncate">
                                {modalData.email}
                            </p>
                        </div>
                    </div>

                    <button
                        type="button"
                        onClick={() => setIsOpen(false)}
                        className="p-1.5 text-gray-400 hover:text-red-500 hover:bg-red-500/10 rounded-lg transition-colors active:scale-95 cursor-pointer"
                        title={t('common.close', 'Close (ESC)')}
                    >
                        <X className="w-5 h-5" />
                    </button>
                </div>

                {/* Content */}
                <div className="p-5 flex flex-col items-center gap-3.5">
                    {/* Detected Verification Type + Freshness Status */}
                    <div className="flex items-center justify-center gap-1.5 flex-wrap min-h-[22px]">
                        <span
                            className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[11px] font-bold border"
                            style={{
                                backgroundColor: 'var(--color-badge-bg)',
                                borderColor: 'var(--color-badge-border)',
                                color: 'var(--color-accent)',
                            }}
                        >
                            {activeMeta.icon}
                            <span>{activeMeta.label}</span>
                        </span>
                        {isRefreshing ? (
                            <span
                                className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-[11px] font-semibold border"
                                style={{
                                    backgroundColor: 'var(--color-badge-bg)',
                                    borderColor: 'var(--color-badge-border)',
                                    color: 'var(--color-accent)',
                                }}
                            >
                                <RefreshCw className="w-3 h-3 animate-spin" />
                                {t('accounts.refreshing_validation_url', 'Fetching fresh link...')}
                            </span>
                        ) : isFreshLink ? (
                            <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full text-[11px] font-semibold bg-emerald-500/10 text-emerald-600 dark:text-emerald-400 border border-emerald-500/30">
                                <CheckCircle2 className="w-3 h-3" />
                                {t('accounts.fresh_validation_url_ready', 'Fresh link ready (expires in a few mins)')}
                            </span>
                        ) : null}
                    </div>

                    {/* QR Code Container (larger size + errorLevel L for long Google URLs) */}
                    <div
                        className="p-4 rounded-2xl shadow-md border border-gray-200 dark:border-gray-700 flex items-center justify-center"
                        style={{ backgroundColor: '#ffffff' }}
                    >
                        <QRCode
                            value={modalData.url}
                            size={256}
                            errorLevel="L"
                            bordered={false}
                            color="#000000"
                            bgColor="#ffffff"
                        />
                    </div>

                    {/* Instructions & Session Expiry Hint */}
                    <div
                        className="rounded-xl p-3 text-center space-y-1.5 w-full border"
                        style={{
                            backgroundColor: 'var(--color-badge-bg)',
                            borderColor: 'var(--color-badge-border)',
                        }}
                    >
                        <div
                            className="flex items-center justify-center gap-1.5 font-bold text-xs"
                            style={{ color: 'var(--color-accent)' }}
                        >
                            <Smartphone className="w-4 h-4" />
                            <span>{t('accounts.scan_with_phone_tooltip', 'Scan with another phone')}</span>
                        </div>
                        <p className="text-[11px] text-gray-700 dark:text-gray-300 leading-relaxed font-medium">
                            {activeMeta.hint}
                        </p>
                    </div>

                    {refreshError && (
                        <div className="w-full flex items-center gap-2 px-3 py-2 rounded-xl bg-amber-500/10 border border-amber-500/30 text-amber-700 dark:text-amber-300 text-[11px] font-medium">
                            <AlertTriangle className="w-3.5 h-3.5 shrink-0" />
                            <span>{refreshError}</span>
                        </div>
                    )}

                    {/* Action Buttons */}
                    <div className="flex flex-col gap-2 w-full pt-0.5">
                        <button
                            type="button"
                            onClick={() => openExternalUrl(modalData.url)}
                            className="w-full flex items-center justify-center gap-1.5 py-2.5 px-3 text-xs font-bold text-white rounded-xl transition-all shadow-sm active:scale-[0.98] cursor-pointer"
                            style={{ backgroundColor: 'var(--color-primary-btn)' }}
                            onMouseEnter={(e) => {
                                e.currentTarget.style.backgroundColor = 'var(--color-primary-btn-hover)';
                            }}
                            onMouseLeave={(e) => {
                                e.currentTarget.style.backgroundColor = 'var(--color-primary-btn)';
                            }}
                        >
                            <ExternalLink className="w-3.5 h-3.5" />
                            <span>{t('accounts.verify_in_browser_btn', 'Verify in Browser')}</span>
                        </button>

                        <div className={`grid gap-2 w-full ${modalData.accountId ? 'grid-cols-2' : 'grid-cols-1'}`}>
                            <button
                                type="button"
                                onClick={handleCopy}
                                className="flex items-center justify-center gap-1.5 py-2 px-3 text-xs font-bold bg-gray-100 dark:bg-gray-800 hover:bg-gray-200 dark:hover:bg-gray-700 text-gray-800 dark:text-gray-200 rounded-xl transition-all border border-gray-200 dark:border-gray-700 active:scale-95 cursor-pointer"
                            >
                                <Copy className="w-3.5 h-3.5" />
                                <span>{t('accounts.copy_validation_url', 'Copy Link')}</span>
                            </button>

                            {modalData.accountId && (
                                <button
                                    type="button"
                                    disabled={isRefreshing}
                                    onClick={() => void refreshVerificationUrl(modalData.accountId!, false, modalData.url)}
                                    className="flex items-center justify-center gap-1.5 py-2 px-3 text-xs font-bold bg-gray-100 dark:bg-gray-800 hover:bg-gray-200 dark:hover:bg-gray-700 disabled:opacity-60 text-gray-800 dark:text-gray-200 rounded-xl transition-all border border-gray-200 dark:border-gray-700 active:scale-95 cursor-pointer"
                                >
                                    <RefreshCw className={`w-3.5 h-3.5 ${isRefreshing ? 'animate-spin' : ''}`} />
                                    <span>{t('accounts.refresh_validation_url_btn', 'Refresh Link')}</span>
                                </button>
                            )}
                        </div>
                    </div>

                    {/* Divider & Method 2 fallback button */}
                    <div className="w-full pt-2 border-t border-gray-100 dark:border-gray-800 flex flex-col items-center gap-2">
                        <span className="text-[10px] text-gray-400 font-semibold uppercase tracking-wider">
                            {t('common.or', 'OR')}
                        </span>
                        <button
                            type="button"
                            onClick={handleSwitchToMethod2}
                            className="w-full flex items-center justify-center gap-2 py-2 px-3 text-xs font-bold bg-amber-500/10 hover:bg-amber-500/20 text-amber-700 dark:text-amber-300 rounded-xl border border-amber-500/30 transition-all active:scale-95 cursor-pointer"
                        >
                            <BookOpen className="w-3.5 h-3.5 text-amber-600 dark:text-amber-400" />
                            <span>
                                {verificationKind === 'video_selfie'
                                    ? t('accounts.verification_method_2_alt_sms', 'Alternative: Cloud Shell SMS Guide (only if SMS option is shown)')
                                    : t('accounts.verification_method_2_title', 'Method 2: Google Cloud Shell SMS Verification Guide')}
                            </span>
                        </button>
                    </div>
                </div>
            </div>
        </div>
    );
};

export default VerificationQrModal;
