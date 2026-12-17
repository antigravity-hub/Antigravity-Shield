/**
 * Antigravity Shield — Unified Error & Verification Type Classifier
 * Classifies upstream Google / Proxy errors and specific verification challenge types
 * (video/selfie, phone/SMS, captcha/reauth, TOS appeal) from URLs and raw error payloads.
 */
import { Account } from '../types/account';
import { extractAccountValidationUrl, isAccountTosViolation } from './guideOpener';

export type ErrorCategory =
    | 'region_restricted'
    | 'subscription_required'
    | 'token_revoked'
    | 'tos_violation'
    | 'validation_required'
    | 'quota_exhausted'
    | 'unknown';

export type VerificationKind =
    | 'video_selfie'
    | 'phone_sms'
    | 'captcha_challenge'
    | 'tos_appeal'
    | 'generic';

export interface ClassifiedAccountError {
    category: ErrorCategory;
    verificationKind: VerificationKind;
    actionUrl: string | null;
    rawReason: string;
    message: string;
    isAppeal: boolean;
}

/**
 * Extract the human-readable error message from nested JSON or plain-text error payloads.
 */
export function extractReadableErrorMessage(raw: string): string {
    const trimmed = raw.trim();
    if (!trimmed) return raw;
    try {
        const parsed = JSON.parse(trimmed);
        let innerParsed = null;
        if (typeof parsed?.error === 'string') {
            try {
                innerParsed = JSON.parse(parsed.error);
            } catch (_) {
                // ignore nested parse error
            }
        }
        const msg =
            innerParsed?.error?.message ||
            parsed?.error?.message ||
            (Array.isArray(parsed?.error?.details) ? parsed.error.details[0]?.message : null) ||
            parsed?.message ||
            raw;
        return String(msg);
    } catch (_) {
        return raw;
    }
}

/**
 * Detect the exact Google verification challenge type from a validation URL and/or reason text.
 */
export function detectVerificationKind(
    url: string | null | undefined,
    rawReason = ''
): VerificationKind {
    const lowerUrl = (url || '').toLowerCase();
    const lowerReason = rawReason.toLowerCase();

    if (
        lowerUrl.includes('forms.gle') ||
        lowerUrl.includes('/appeal') ||
        lowerReason.includes('tos_violation') ||
        lowerReason.includes('terms of service') ||
        lowerReason.includes('consumer_suspended')
    ) {
        return 'tos_appeal';
    }

    if (
        lowerUrl.includes('/video-verification') ||
        lowerUrl.includes('video_verification') ||
        lowerReason.includes('video-verification') ||
        lowerReason.includes('take a selfie') ||
        lowerReason.includes('record a short video')
    ) {
        return 'video_selfie';
    }

    if (
        lowerUrl.includes('/challenge/ipp') ||
        lowerUrl.includes('/challenge/iap') ||
        lowerUrl.includes('myaccount.google.com/phone') ||
        lowerReason.includes('sms') ||
        lowerReason.includes('text message') ||
        (lowerReason.includes('phone number') && !lowerReason.includes('device or phone'))
    ) {
        return 'phone_sms';
    }

    if (
        lowerUrl.includes('recaptcha') ||
        lowerUrl.includes('/challenge/recaptcha') ||
        lowerReason.includes('captcha') ||
        lowerReason.includes('unusual activity')
    ) {
        return 'captcha_challenge';
    }

    if (!lowerUrl && lowerReason.includes('further action is required')) {
        return 'phone_sms';
    }

    return 'generic';
}

/**
 * Single-source-of-truth classifier for an Account's current error / block state.
 */
export function classifyAccountError(account: Account | null | undefined): ClassifiedAccountError {
    if (!account) {
        return {
            category: 'unknown',
            verificationKind: 'generic',
            actionUrl: null,
            rawReason: '',
            message: '',
            isAppeal: false,
        };
    }

    const rawReason =
        account.validation_blocked_reason ||
        account.disabled_reason ||
        account.quota?.forbidden_reason ||
        account.proxy_disabled_reason ||
        '';
    const lowerReason = rawReason.toLowerCase();
    const actionUrl = extractAccountValidationUrl(account);
    const message = extractReadableErrorMessage(rawReason);

    if (
        lowerReason.includes('user location is not supported') ||
        lowerReason.includes('location is not supported') ||
        lowerReason.includes('geofenced') ||
        lowerReason.includes('region restricted') ||
        lowerReason.includes('country is not supported') ||
        (lowerReason.includes('failed_precondition') &&
            (lowerReason.includes('location') || lowerReason.includes('region')))
    ) {
        return {
            category: 'region_restricted',
            verificationKind: 'generic',
            actionUrl,
            rawReason,
            message,
            isAppeal: false,
        };
    }

    if (
        lowerReason.includes('subscription_required') ||
        lowerReason.includes('subscription required') ||
        lowerReason.includes('#3501') ||
        lowerReason.includes('3501') ||
        lowerReason.includes('valid license') ||
        lowerReason.includes('request a license') ||
        lowerReason.includes('google one ai premium')
    ) {
        return {
            category: 'subscription_required',
            verificationKind: 'generic',
            actionUrl,
            rawReason,
            message,
            isAppeal: false,
        };
    }

    if (
        lowerReason.includes('invalid_grant') ||
        lowerReason.includes('token has been expired or revoked') ||
        lowerReason.includes('token revoked') ||
        lowerReason.includes('token expired') ||
        lowerReason.includes('invalid_token') ||
        lowerReason.includes('oauth_reauth_required')
    ) {
        return {
            category: 'token_revoked',
            verificationKind: 'generic',
            actionUrl,
            rawReason,
            message,
            isAppeal: false,
        };
    }

    if (
        isAccountTosViolation(account) ||
        lowerReason.includes('account_disabled') ||
        lowerReason.includes('violation')
    ) {
        return {
            category: 'tos_violation',
            verificationKind: 'tos_appeal',
            actionUrl,
            rawReason,
            message,
            isAppeal: true,
        };
    }

    if (
        lowerReason.includes('resource_exhausted') ||
        lowerReason.includes('429') ||
        lowerReason.includes('quota_exhausted')
    ) {
        return {
            category: 'quota_exhausted',
            verificationKind: 'generic',
            actionUrl,
            rawReason,
            message,
            isAppeal: false,
        };
    }

    if (
        account.validation_blocked ||
        lowerReason.includes('verify your account') ||
        lowerReason.includes('further action') ||
        lowerReason.includes('validation required') ||
        lowerReason.includes('validation_required') ||
        Boolean(actionUrl)
    ) {
        const verificationKind = detectVerificationKind(actionUrl, rawReason);
        return {
            category: 'validation_required',
            verificationKind,
            actionUrl,
            rawReason,
            message,
            isAppeal: verificationKind === 'tos_appeal',
        };
    }

    return {
        category: 'unknown',
        verificationKind: 'generic',
        actionUrl,
        rawReason,
        message,
        isAppeal: false,
    };
}
