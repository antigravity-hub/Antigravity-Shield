/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import { useCallback, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Account } from '../types/account';
import { copyToClipboard } from '../utils/clipboard';
import { openExternalUrl } from '../utils/guideOpener';
import { resolveFreshValidationUrl } from '../utils/validationUrlResolver';
import { showToast } from '../components/common/ToastContainer';

type ValidationActionKind = 'copy' | 'open';

export function useValidationUrlActions() {
    const { t } = useTranslation();
    const [busyKeys, setBusyKeys] = useState<Set<string>>(new Set());

    const setBusy = useCallback((key: string, busy: boolean) => {
        setBusyKeys((prev) => {
            const next = new Set(prev);
            if (busy) {
                next.add(key);
            } else {
                next.delete(key);
            }
            return next;
        });
    }, []);

    const isActionBusy = useCallback(
        (accountId: string, action: ValidationActionKind): boolean => {
            return busyKeys.has(`${accountId}:${action}`);
        },
        [busyKeys]
    );

    const handleCopyValidationUrl = useCallback(
        async (account: Account, fallbackUrl: string | null): Promise<void> => {
            const key = `${account.id}:copy`;
            if (busyKeys.has(key)) return;

            setBusy(key, true);
            try {
                const result = await resolveFreshValidationUrl(account, fallbackUrl);
                if (result.status === 'healthy') {
                    showToast(t('accounts.verification_cleared', 'Account verified and unlocked!'), 'success');
                    return;
                }
                if (result.url) {
                    await copyToClipboard(result.url);
                    showToast(t('accounts.validation_url_copied', 'Verification link copied to clipboard'), 'success');
                }
            } finally {
                setBusy(key, false);
            }
        },
        [busyKeys, setBusy, t]
    );

    const handleOpenValidationUrl = useCallback(
        async (account: Account, fallbackUrl: string | null): Promise<void> => {
            const key = `${account.id}:open`;
            if (busyKeys.has(key)) return;

            setBusy(key, true);
            try {
                const result = await resolveFreshValidationUrl(account, fallbackUrl);
                if (result.status === 'healthy') {
                    showToast(t('accounts.verification_cleared', 'Account verified and unlocked!'), 'success');
                    return;
                }
                if (result.url) {
                    await openExternalUrl(result.url);
                }
            } finally {
                setBusy(key, false);
            }
        },
        [busyKeys, setBusy, t]
    );

    return {
        isActionBusy,
        handleCopyValidationUrl,
        handleOpenValidationUrl,
    };
}
