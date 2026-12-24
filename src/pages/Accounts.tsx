/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */


import {
  ArrowUpDown,
  Bot,
  Calendar,
  Clock,
  Download,
  FolderGit2,
  LayoutGrid,
  List,
  RefreshCw,
  Search,
  Sparkles,
  Square,
  ToggleLeft,
  ToggleRight,
  Trash2,
  Upload,
  Wrench,
  X,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import AccountDetailsDialog from "../components/accounts/AccountDetailsDialog";
import AccountGrid from "../components/accounts/AccountGrid";
import AccountTable from "../components/accounts/AccountTable";
import AddAccountDialog from "../components/accounts/AddAccountDialog";
import DeviceFingerprintDialog from "../components/accounts/DeviceFingerprintDialog";
import ModalDialog from "../components/common/ModalDialog";
import Pagination from "../components/common/Pagination";
import AccountErrorDialog from "../components/accounts/AccountErrorDialog";
import VerificationRequiredBanner from "../components/common/VerificationRequiredBanner";
import { FleetVelocityGauge } from "../components/dashboard/FleetVelocityGauge";
import { showToast } from "../components/common/ToastContainer";
import { exportAccounts } from "../services/accountService";
import { useAccountStore } from "../stores/useAccountStore";
import { useConfigStore } from "../stores/useConfigStore";
import { useIdeSlotsStore } from "../stores/useIdeSlotsStore";
import { ActiveIsolatedSlotsBar } from "../components/accounts/ActiveIsolatedSlotsBar";
import { IdeHubRecoveryBanner } from "../components/accounts/IdeHubRecoveryBanner";
import { ReauthAccountModal } from "../components/accounts/ReauthAccountModal";
import { Account } from "../types/account";
import { cn } from "../utils/cn";
import { isTauri } from "../utils/env";
import { request as invoke } from "../utils/request";
import { getAccountWeeklyReset, isAccountQuotaExhausted } from "../utils/quota";
import { reorderAccountsPreservingFamily, clusterAccountsByFamily } from "../utils/familyGroup";
import { useTranslation } from "react-i18next";
import { useLocation } from "react-router-dom";
import { CONTAINER_MAX_WIDTH } from "../constants/layout";

type FilterType = "all" | "pro" | "ultra" | "free";
type ViewMode = "list" | "grid";
export type QuotaWindow = "5h" | "weekly";
export type QuotaProvider = "gemini" | "claude";


function Accounts() {
  const { t } = useTranslation();
  const location = useLocation();
  const {
    accounts,
    currentAccount,
    fetchAccounts,
    addAccount,
    deleteAccount,
    deleteAccounts,
    switchAccount,
    refreshQuota,
    recheckAccount,
    toggleProxyStatus,
    reorderAccounts,
    warmUpAccounts,
    warmUpAccount,
    updateAccountLabel,
    lastSyncedAt,
    refreshAllQuotas,
  } = useAccountStore();
  const { config, showAllQuotas, toggleShowAllQuotas, toggleAutoWarm } = useConfigStore();
  const isAutoWarmEnabled = config?.scheduled_warmup?.enabled ?? true;

  const [searchQuery, setSearchQuery] = useState('');
  const [selectedProjectFilter, setSelectedProjectFilter] = useState<string | null>(null);
  const [showProjectsPanel, setShowProjectsPanel] = useState(false);
  const { slots: ideSlots, projects: activeProjects, fetchSlots, fetchProjects } = useIdeSlotsStore();

  useEffect(() => {
    fetchSlots();
    fetchProjects(168);
  }, [fetchSlots, fetchProjects]);

  useEffect(() => {
    const state = location.state as { email?: string; projectPath?: string } | null;
    if (state?.email) {
      setSearchQuery(state.email);
      setFilter('all');
      setCurrentPage(1);
    }
    if (state?.projectPath) {
      setSelectedProjectFilter(state.projectPath);
      setShowProjectsPanel(true);
      setFilter('all');
      setCurrentPage(1);
    }
  }, [location.state]);
  const [filter, setFilter] = useState<FilterType>('all');
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [viewMode, setViewMode] = useState<ViewMode>(() => {
    const saved = localStorage.getItem('accounts_view_mode');
    return (saved === 'list' || saved === 'grid') ? saved : 'list';
  });
  const [quotaWindow, setQuotaWindow] = useState<QuotaWindow>(() => {
    const saved = localStorage.getItem('accounts_quota_window');
    return (saved === '5h' || saved === 'weekly') ? saved : '5h';
  });

  useEffect(() => {
    localStorage.setItem('accounts_quota_window', quotaWindow);
  }, [quotaWindow]);

  const [quotaProvider, setQuotaProvider] = useState<QuotaProvider>(() => {
    const saved = localStorage.getItem('accounts_quota_provider');
    return (saved === 'gemini' || saved === 'claude') ? saved : 'gemini';
  });

  const [autoSort, setAutoSort] = useState<boolean>(() => {
    return localStorage.getItem('accounts_auto_sort') === 'true';
  });

  const [showLastUsed, setShowLastUsed] = useState<boolean>(() => {
    return localStorage.getItem('accounts_show_last_used') === 'true';
  });

  // Save view mode preference
  useEffect(() => {
    localStorage.setItem('accounts_view_mode', viewMode);
  }, [viewMode]);

  // Save quota provider preference
  useEffect(() => {
    localStorage.setItem('accounts_quota_provider', quotaProvider);
  }, [quotaProvider]);

  useEffect(() => {
    localStorage.setItem('accounts_auto_sort', String(autoSort));
  }, [autoSort]);

  useEffect(() => {
    localStorage.setItem('accounts_show_last_used', String(showLastUsed));
  }, [showLastUsed]);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());
  const [deviceAccount, setDeviceAccount] = useState<Account | null>(null);
  const [detailsAccount, setDetailsAccount] = useState<Account | null>(null);
  const [deleteConfirmId, setDeleteConfirmId] = useState<string | null>(null);
  const [isBatchDelete, setIsBatchDelete] = useState(false);
  const [toggleProxyConfirm, setToggleProxyConfirm] = useState<{
    accountId: string;
    enable: boolean;
  } | null>(null);
  const [isWarmupConfirmOpen, setIsWarmupConfirmOpen] = useState(false);
  const [isWarmuping, setIsWarmuping] = useState(false);
  const [refreshingIds, setRefreshingIds] = useState<Set<string>>(new Set());
  const [errorAccountId, setErrorAccountId] = useState<string | null>(null);

  const handleWarmup = async (accountId: string) => {
    setRefreshingIds((prev) => {
      const next = new Set(prev);
      next.add(accountId);
      return next;
    });
    try {
      const msg = await warmUpAccount(accountId);
      showToast(msg, "success");
    } catch (error) {
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      setRefreshingIds((prev) => {
        const next = new Set(prev);
        next.delete(accountId);
        return next;
      });
    }
  };

  const handleUpdateLabel = async (accountId: string, label: string) => {
    try {
      await updateAccountLabel(accountId, label);
      showToast(t('accounts.label_updated', 'Label updated'), 'success');
    } catch (error) {
      showToast(`${t('common.error')}: ${error}`, 'error');
    }
  };

  const handleWarmupAll = async () => {
    setIsWarmupConfirmOpen(false);
    setIsWarmuping(true);
    try {
      const isBatch = selectedIds.size > 0;
      if (isBatch) {
        const ids = Array.from(selectedIds);
        setRefreshingIds(new Set(ids));
        const results = await Promise.allSettled(
          ids.map((id) => warmUpAccount(id)),
        );
        let successCount = 0;
        results.forEach((r) => {
          if (r.status === "fulfilled") successCount++;
        });
        showToast(
          t("accounts.warmup_batch_triggered", { count: successCount }),
          "success",
        );
      } else {
        const msg = await warmUpAccounts();
        if (msg) {
          showToast(msg, "success");
        } else {
          showToast(
            t("accounts.warmup_all_triggered", "Full warmup task triggered"),
            "success",
          );
        }
      }
    } catch (error) {
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      setIsWarmuping(false);
      setRefreshingIds(new Set());
    }
  };

  const fileInputRef = useRef<HTMLInputElement>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const [containerSize, setContainerSize] = useState({ width: 0, height: 0 });

  useEffect(() => {
    if (!containerRef.current) return;
    const resizeObserver = new ResizeObserver((entries) => {
      for (let entry of entries) {
        setContainerSize({
          width: entry.contentRect.width,
          height: entry.contentRect.height,
        });
      }
    });
    resizeObserver.observe(containerRef.current);
    return () => resizeObserver.disconnect();
  }, []);

  // Pagination State
  const [currentPage, setCurrentPage] = useState(1);
  const [localPageSize, setLocalPageSize] = useState<number | null>(() => {
    const saved = localStorage.getItem("accounts_page_size");
    return saved ? parseInt(saved) : null;
  }); // 本地分页大小status

  // Save page size preference
  useEffect(() => {
    if (localPageSize !== null) {
      localStorage.setItem("accounts_page_size", localPageSize.toString());
    }
  }, [localPageSize]);

  // 动态计算分页条数
  const ITEMS_PER_PAGE = useMemo(() => {
    // 优先使用本地set的分页大小
    if (localPageSize && localPageSize > 0) {
      return localPageSize;
    }

    // 其次使用userconfig的固定值
    if (config?.accounts_page_size && config.accounts_page_size > 0) {
      return config.accounts_page_size;
    }

    // 回退到原有的动态计算逻辑
    if (!containerSize.height) return viewMode === "grid" ? 6 : 8;

    if (viewMode === "list") {
      const headerHeight = 36; // 缩深后的表头高度
      const rowHeight = 72; // 包含多行modelinfo后的实际行高
      // 计算能容纳多少行, default最低 10 行
      const autoFitCount = Math.floor(
        (containerSize.height - headerHeight) / rowHeight,
      );
      return Math.max(10, autoFitCount);
    } else {
      const cardHeight = 180; // AccountCard 实际高度 (含间距)
      const gap = 16; // gap-4

      // 匹配 Tailwind 断点逻辑
      let cols = 1;
      if (containerSize.width >= 1200)
        cols = 4; // xl (约为 1280 左右)
      else if (containerSize.width >= 900)
        cols = 3; // lg (约为 1024 左右)
      else if (containerSize.width >= 600) cols = 2; // md (约为 768 左右)

      const rows = Math.max(
        1,
        Math.floor((containerSize.height + gap) / (cardHeight + gap)),
      );
      return cols * rows;
    }
  }, [localPageSize, config?.accounts_page_size, containerSize, viewMode]);

  useEffect(() => {
    fetchAccounts();
  }, []);

  // Reset pagination when view mode changes to avoid empty pages or confusion
  useEffect(() => {
    setCurrentPage(1);
  }, [viewMode]);

  // 搜索过滤逻辑
  const searchedAccounts = useMemo(() => {
    if (!searchQuery) return accounts;
    const lowQuery = searchQuery.toLowerCase();
    return accounts.filter((a) => a.email.toLowerCase().includes(lowQuery));
  }, [accounts, searchQuery]);

  // 计算各筛选status下的数量 (基于搜索结果)
  const filterCounts = useMemo(() => {
    return {
      all: searchedAccounts.length,
      pro: searchedAccounts.filter((a) =>
        a.quota?.subscription_tier?.toLowerCase().includes("pro"),
      ).length,
      ultra: searchedAccounts.filter((a) =>
        a.quota?.subscription_tier?.toLowerCase().includes("ultra"),
      ).length,
      free: searchedAccounts.filter((a) => {
        const tier = a.quota?.subscription_tier?.toLowerCase();
        return tier && !tier.includes("pro") && !tier.includes("ultra");
      }).length,
    };
  }, [searchedAccounts]);

  // Filter和搜索最终结果
  const filteredAccounts = useMemo(() => {
    let result = searchedAccounts;

    if (filter === "pro") {
      result = result.filter((a) =>
        a.quota?.subscription_tier?.toLowerCase().includes("pro"),
      );
    } else if (filter === "ultra") {
      result = result.filter((a) =>
        a.quota?.subscription_tier?.toLowerCase().includes("ultra"),
      );
    } else if (filter === "free") {
      result = result.filter((a) => {
        const tier = a.quota?.subscription_tier?.toLowerCase();
        return tier && !tier.includes("pro") && !tier.includes("ultra");
      });
    }

    if (selectedProjectFilter) {
      const normFilter = selectedProjectFilter.replace(/\\/g, '/').toLowerCase();
      const proj = activeProjects.find((pr) => pr.workspace_path.replace(/\\/g, '/').toLowerCase() === normFilter);
      const allowedEmails = new Set((proj?.accounts || []).map((a) => a.email.toLowerCase()));
      const slotAccountIds = new Set(ideSlots.filter((sl) => sl.is_running && sl.project_path && sl.project_path.replace(/\\/g, '/').toLowerCase() === normFilter).map((sl) => sl.account_id));
      result = result.filter((a) => allowedEmails.has(a.email.toLowerCase()) || slotAccountIds.has(a.id));
    }

    return result;
  }, [searchedAccounts, filter, selectedProjectFilter, activeProjects, ideSlots]);

  const getAccountQuotaScores = (account: Account) => {
    // 0. Usability/health check: accounts with errors, disabled or forbidden should be at the bottom
    const isUsable = !account.disabled && !account.proxy_disabled && !account.quota?.is_forbidden && !account.validation_blocked;

    // 1. Calculate 5-hour quota percentage (0-100)
    // Priority: use non-thinking models in account.quota.models (which matches the exact UI display)
    let fiveHourScore = 0;
    const models = account.quota?.models;
    if (models && models.length > 0) {
      const nonThinking = models.filter(m => !m.name.toLowerCase().includes('thinking'));
      const targetModels = nonThinking.length > 0 ? nonThinking : models;
      const sum = targetModels.reduce((acc, m) => acc + (m.percentage || 0), 0);
      fiveHourScore = Math.round(sum / targetModels.length);
    } else {
      let fgSum = 0;
      let fgCount = 0;
      for (const group of account.quota?.quota_groups || []) {
        for (const b of group.buckets || []) {
          const win = (b.window || '').toLowerCase();
          const id = (b.bucket_id || '').toLowerCase();
          if (win.includes('5h') || id.includes('5h') || win.includes('hour') || id.includes('hour')) {
            fgSum += (b.remaining_fraction !== undefined ? b.remaining_fraction : 0) * 100;
            fgCount++;
          }
        }
      }
      if (fgCount > 0) {
        fiveHourScore = Math.round(fgSum / fgCount);
      }
    }

    // 2. Weekly Quota fraction / percentage (0-100)
    let weeklyQuotaScore = 0;
    let wSum = 0;
    let wCount = 0;
    for (const group of account.quota?.quota_groups || []) {
      for (const b of group.buckets || []) {
        const win = (b.window || '').toLowerCase();
        const id = (b.bucket_id || '').toLowerCase();
        if (win.includes('week') || id.includes('week')) {
          wSum += (b.remaining_fraction !== undefined ? b.remaining_fraction : 0) * 100;
          wCount++;
        }
      }
    }
    if (wCount > 0) {
      weeklyQuotaScore = Math.round(wSum / wCount);
    } else if (account.quota && account.quota.models && account.quota.models.length > 0) {
      weeklyQuotaScore = fiveHourScore;
    }

    // 3. Weekly reset countdown hours (from getAccountWeeklyReset)
    // Higher hours remaining means further away from reset / more cycle remaining (e.g. 7d/162h > 4d/91h > 2d/40h > 1d/22h)
    const weeklyReset = getAccountWeeklyReset(account, quotaProvider);
    const weeklyResetHours = weeklyReset.totalHours || 0;

    return {
      isUsable,
      fiveHourScore,
      weeklyQuotaScore,
      weeklyResetHours,
    };
  };

  // Sort logic (Auto Sort: 优先可用account -> 排除已耗尽account排到末尾 -> 5H 剩余quota从高到低 -> 次级按周quota比例 -> 同级按 Weekly Reset 倒计时从多到少)
  const sortedAccounts = useMemo(() => {
    let result: Account[] = [];
    if (!autoSort) {
      result = [...filteredAccounts].sort((a, b) => {
        const isUsableA = !a.disabled && !a.proxy_disabled && !a.quota?.is_forbidden && !a.validation_blocked;
        const isUsableB = !b.disabled && !b.proxy_disabled && !b.quota?.is_forbidden && !b.validation_blocked;
        if (isUsableA !== isUsableB) {
          return isUsableA ? -1 : 1;
        }
        const exhA = isAccountQuotaExhausted(a);
        const exhB = isAccountQuotaExhausted(b);
        if (exhA !== exhB) return exhA ? 1 : -1;
        return 0;
      });
    } else {
      result = [...filteredAccounts].sort((a, b) => {
        const scoreA = getAccountQuotaScores(a);
        const scoreB = getAccountQuotaScores(b);

        // 0. Usable accounts first (disabled/error accounts to the very bottom)
        if (scoreA.isUsable !== scoreB.isUsable) {
          return scoreA.isUsable ? -1 : 1;
        }

        // 0.5. Exhausted accounts (0% 5h and 0% weekly) move to the bottom of usable accounts
        const exhA = isAccountQuotaExhausted(a);
        const exhB = isAccountQuotaExhausted(b);
        if (exhA !== exhB) {
          return exhA ? 1 : -1;
        }

        // 1. Primary: 5H Quota percentage (higher is better)
        if (scoreB.fiveHourScore !== scoreA.fiveHourScore) {
          return scoreB.fiveHourScore - scoreA.fiveHourScore;
        }

        // 2. Secondary: Weekly Quota percentage (higher is better)
        if (scoreB.weeklyQuotaScore !== scoreA.weeklyQuotaScore) {
          return scoreB.weeklyQuotaScore - scoreA.weeklyQuotaScore;
        }

        // 3. Tertiary (Tie-breaker): Weekly Reset hours (higher is better: e.g. 162h > 91h > 40h > 22h)
        return scoreB.weeklyResetHours - scoreA.weeklyResetHours;
      });
    }

    return reorderAccountsPreservingFamily(result);
  }, [filteredAccounts, autoSort, quotaProvider]);

  // Full family clustering map so family relationships are preserved across pagination boundaries
  const { accountFamilyMap } = useMemo(
    () => clusterAccountsByFamily(sortedAccounts),
    [sortedAccounts]
  );

  // Pagination Logic
  const paginatedAccounts = useMemo(() => {
    const startIndex = (currentPage - 1) * ITEMS_PER_PAGE;
    return sortedAccounts.slice(startIndex, startIndex + ITEMS_PER_PAGE);
  }, [sortedAccounts, currentPage, ITEMS_PER_PAGE]);

  const handlePageChange = (page: number) => {
    setCurrentPage(page);
  };

  // 清empty选择当过滤改变 并reset分页
  useEffect(() => {
    setSelectedIds(new Set());
    setCurrentPage(1);
  }, [filter, searchQuery]);

  const handleToggleSelect = (id: string) => {
    const newSet = new Set(selectedIds);
    if (newSet.has(id)) {
      newSet.delete(id);
    } else {
      newSet.add(id);
    }
    setSelectedIds(newSet);
  };

  const handleToggleAll = () => {
    // 全选current页的所有项
    const currentIds = paginatedAccounts.map((a) => a.id);
    const allSelected = currentIds.every((id) => selectedIds.has(id));

    const newSet = new Set(selectedIds);
    if (allSelected) {
      currentIds.forEach((id) => newSet.delete(id));
    } else {
      currentIds.forEach((id) => newSet.add(id));
    }
    setSelectedIds(newSet);
  };

  const handleAddAccount = async (email: string, refreshToken: string) => {
    await addAccount(email, refreshToken);
  };

  const [switchingAccountId, setSwitchingAccountId] = useState<string | null>(
    null,
  );
  const [switchingTarget, setSwitchingTarget] = useState<string | null>(null);
  const switchingTargetsRef = useRef<Set<string>>(new Set());

  const handleSwitch = async (accountId: string, targetIde?: string) => {
    const target = targetIde || 'platform';
    if (switchingTargetsRef.current.has(target)) return;

    switchingTargetsRef.current.add(target);
    setSwitchingAccountId(accountId);
    setSwitchingTarget(target);
    console.log("[Accounts] handleSwitch called for:", accountId, "targetIde:", target);
    try {
      await switchAccount(accountId, target);
      showToast(t("common.success"), "success");
    } catch (error) {
      if (String(error).includes("NEEDS_REAUTH_SCOPE:")) {
        return;
      }
      console.error("[Accounts] Switch failed:", error);
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      // Add a small delay for smoother UX
      setTimeout(() => {
        switchingTargetsRef.current.delete(target);
        setSwitchingAccountId((prev) => (prev === accountId ? null : prev));
        setSwitchingTarget((prev) => (prev === target ? null : prev));
      }, 500);
    }
  };

  const handleRefresh = async (accountId: string) => {
    setRefreshingIds((prev) => {
      const next = new Set(prev);
      next.add(accountId);
      return next;
    });
    try {
      const res = await recheckAccount(accountId);
      if (res.verdict === 'healthy') {
        showToast(t("accounts.recheck_success", "Account verified: quota and inference live & healthy!"), "success");
      } else if (res.verdict === 'tos_violation') {
        showToast(t("accounts.recheck_tos", "Account is still suspended by Google (TOS violation). Appeal is pending."), "error");
      } else if (res.verdict === 'validation_required') {
        showToast(t("accounts.recheck_verification", "Google identity verification challenge required."), "warning");
      } else if (res.verdict === 'region_restricted') {
        showToast(t("accounts.recheck_region", "Region restricted: location not supported by Google AI."), "warning");
      } else {
        showToast(`${t("common.error")}: ${res.probe?.message || res.verdict}`, "error");
      }
    } catch (error) {
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      setRefreshingIds((prev) => {
        const next = new Set(prev);
        next.delete(accountId);
        return next;
      });
    }
  };

  const handleBatchDelete = () => {
    if (selectedIds.size === 0) return;
    setIsBatchDelete(true);
  };

  const executeBatchDelete = async () => {
    setIsBatchDelete(false);
    try {
      const ids = Array.from(selectedIds);
      console.log("[Accounts] Batch deleting:", ids);
      await deleteAccounts(ids);
      setSelectedIds(new Set());
      console.log("[Accounts] Batch delete success");
      showToast(t("common.success"), "success");
    } catch (error) {
      console.error("[Accounts] Batch delete failed:", error);
      showToast(`${t("common.error")}: ${error}`, "error");
    }
  };

  const handleDelete = (accountId: string) => {
    console.log("[Accounts] Request to delete:", accountId);
    setDeleteConfirmId(accountId);
  };

  const executeDelete = async () => {
    if (!deleteConfirmId) return;

    try {
      console.log("[Accounts] Executing delete for:", deleteConfirmId);
      await deleteAccount(deleteConfirmId);
      console.log("[Accounts] Delete success");
      showToast(t("common.success"), "success");
    } catch (error) {
      console.error("[Accounts] Delete failed:", error);
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      setDeleteConfirmId(null);
    }
  };

  const handleToggleProxy = (accountId: string, currentlyDisabled: boolean) => {
    setToggleProxyConfirm({ accountId, enable: currentlyDisabled });
  };

  const executeToggleProxy = async () => {
    if (!toggleProxyConfirm) return;

    try {
      await toggleProxyStatus(
        toggleProxyConfirm.accountId,
        toggleProxyConfirm.enable,
        toggleProxyConfirm.enable
          ? undefined
          : t("accounts.proxy_disabled_reason_manual"),
      );
      showToast(t("common.success"), "success");
    } catch (error) {
      console.error("[Accounts] Toggle proxy status failed:", error);
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      setToggleProxyConfirm(null);
    }
  };

  const handleBatchToggleProxy = async (enable: boolean) => {
    if (selectedIds.size === 0) return;

    try {
      const promises = Array.from(selectedIds).map((id) =>
        toggleProxyStatus(
          id,
          enable,
          enable ? undefined : t("accounts.proxy_disabled_reason_batch"),
        ),
      );
      await Promise.all(promises);
      showToast(
        enable
          ? t("accounts.toast.proxy_enabled", { count: selectedIds.size })
          : t("accounts.toast.proxy_disabled", { count: selectedIds.size }),
        "success",
      );
      setSelectedIds(new Set());
    } catch (error) {
      console.error("[Accounts] Batch toggle proxy status failed:", error);
      showToast(`${t("common.error")}: ${error}`, "error");
    }
  };

  const [isRefreshing, setIsRefreshing] = useState(false);
  const [isRefreshConfirmOpen, setIsRefreshConfirmOpen] = useState(false);
  const [refreshCooldown, setRefreshCooldown] = useState(0);
  const [, setTimeTick] = useState(0);
  const cancelRefreshRef = useRef(false);

  useEffect(() => {
    const ticker = setInterval(() => {
      setTimeTick((prev) => prev + 1);
    }, 15000);
    return () => clearInterval(ticker);
  }, []);

  useEffect(() => {
    if (refreshCooldown <= 0) return;
    const timer = setTimeout(() => {
      setRefreshCooldown((prev) => Math.max(0, prev - 1));
    }, 1000);
    return () => clearTimeout(timer);
  }, [refreshCooldown]);

  const getFreshnessDisplay = () => {
    if (!lastSyncedAt) {
      return { text: t("accounts.sync_freshness.never", "Not synced yet"), minutes: 999 };
    }
    const diffSec = Math.floor((Date.now() - lastSyncedAt) / 1000);
    if (diffSec < 45) {
      return { text: t("accounts.sync_freshness.just_now", "Synced: Just now"), minutes: 0 };
    }
    const diffMin = Math.floor(diffSec / 60);
    if (diffMin < 60) {
      return { text: t("accounts.sync_freshness.minutes_ago", { count: diffMin, defaultValue: `Synced: ${diffMin}m ago` }), minutes: diffMin };
    }
    const diffHr = Math.floor(diffMin / 60);
    return { text: t("accounts.sync_freshness.hours_ago", { count: diffHr, defaultValue: `Synced: ${diffHr}h ago` }), minutes: diffMin };
  };

  const handleRefreshClick = () => {
    if (refreshCooldown > 0) return;
    setIsRefreshConfirmOpen(true);
  };

  const handleStopRefresh = () => {
    cancelRefreshRef.current = true;
    showToast(t("accounts.refresh_stopping", "Stopping refresh..."), "info");
  };

  const executeRefresh = async () => {
    setIsRefreshConfirmOpen(false);
    setIsRefreshing(true);
    cancelRefreshRef.current = false;
    try {
      const isBatch = selectedIds.size > 0;

      if (!isBatch) {
        // High-speed parallel batch refresh across all accounts via backend
        setRefreshingIds(new Set(accounts.map((a) => a.id)));
        const stats = await refreshAllQuotas();
        if (stats.failed === 0) {
          showToast(
            t("accounts.refresh_selected", { count: stats.success }),
            "success",
          );
        } else {
          showToast(
            `${t("common.success")}: ${stats.success}, ${t("common.error")}: ${stats.failed}`,
            "warning",
          );
        }
        return;
      }

      let successCount = 0;
      let failedCount = 0;
      const details: string[] = [];

      const targetAccounts = accounts.filter((a) => selectedIds.has(a.id));
      setRefreshingIds(new Set(targetAccounts.map((a) => a.id)));

      for (let i = 0; i < targetAccounts.length; i++) {
        if (cancelRefreshRef.current) {
          showToast(t("accounts.refresh_stopped", "Refresh stopped"), "warning");
          break;
        }
        const acc = targetAccounts[i];
        try {
          await refreshQuota(acc.id);
          successCount++;
        } catch (err) {
          failedCount++;
          details.push(`${acc.email}: ${err}`);
        }
        setRefreshingIds((prev) => {
          const next = new Set(prev);
          next.delete(acc.id);
          return next;
        });
      }

      if (!cancelRefreshRef.current) {
        if (failedCount === 0) {
          showToast(
            t("accounts.refresh_selected", { count: successCount }),
            "success",
          );
        } else {
          showToast(
            `${t("common.success")}: ${successCount}, ${t("common.error")}: ${failedCount}`,
            "warning",
          );
          if (details.length > 0) {
            console.warn("Refresh failures:", details);
          }
        }
      }
    } catch (error) {
      showToast(`${t("common.error")}: ${error}`, "error");
    } finally {
      setIsRefreshing(false);
      setRefreshingIds(new Set());
      setRefreshCooldown(20);
    }
  };

  const exportAccountsToJson = async (accountsToExport: Account[]) => {
    try {
      if (accountsToExport.length === 0) {
        showToast(t("dashboard.toast.export_no_accounts"), "warning");
        return;
      }

      // 1. Get export data from API (contains refresh_token)
      const accountIds = accountsToExport.map((acc) => acc.id);
      const response = await exportAccounts(accountIds);

      if (!response.accounts || response.accounts.length === 0) {
        showToast(t("dashboard.toast.export_no_accounts"), "warning");
        return;
      }

      const exportData = response.accounts;
      const content = JSON.stringify(exportData, null, 2);
      const fileName = `antigravity_accounts_${new Date().toISOString().split("T")[0]}.json`;

      // 2. Determine Path & Export
      if (isTauri()) {
        let path: string | null = null;
        const { join } = await import("@tauri-apps/api/path");

        if (config?.default_export_path) {
          // Use default path
          path = await join(config.default_export_path, fileName);
        } else {
          // Use Native Dialog
          const { save } = await import("@tauri-apps/plugin-dialog");
          path = await save({
            filters: [
              {
                name: "JSON",
                extensions: ["json"],
              },
            ],
            defaultPath: fileName,
          });
        }

        if (!path) return; // Cancelled

        // 3. Write File
        await invoke("save_text_file", { path, content });
        showToast(`${t("common.success")} ${path}`, "success");
      } else {
        // Web 模式：使用浏览器下载
        const blob = new Blob([content], { type: "application/json" });
        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = fileName;
        document.body.appendChild(a);
        a.click();
        document.body.removeChild(a);
        URL.revokeObjectURL(url);
        showToast(
          t("dashboard.toast.export_success", { path: fileName }),
          "success",
        );
      }
    } catch (error: any) {
      console.error("Export failed:", error);
      showToast(`${t("common.error")}: ${error}`, "error");
    }
  };

  const handleExport = () => {
    const idsToExport =
      selectedIds.size > 0
        ? Array.from(selectedIds)
        : accounts.map((a) => a.id);

    const accountsToExport = accounts.filter((a) => idsToExport.includes(a.id));
    exportAccountsToJson(accountsToExport);
  };

  const handleExportOne = (accountId: string) => {
    const account = accounts.find((a) => a.id === accountId);
    if (account) {
      exportAccountsToJson([account]);
    }
  };

  const processImportData = async (content: string) => {
    let importData: Array<{ email?: string; refresh_token?: string }>;
    try {
      importData = JSON.parse(content);
    } catch {
      showToast(t("accounts.import_invalid_format"), "error");
      return;
    }

    if (!Array.isArray(importData) || importData.length === 0) {
      showToast(t("accounts.import_invalid_format"), "error");
      return;
    }

    const validEntries = importData.filter(
      (item) =>
        item.refresh_token &&
        typeof item.refresh_token === "string" &&
        item.refresh_token.startsWith("1//"),
    );

    if (validEntries.length === 0) {
      showToast(t("accounts.import_invalid_format"), "error");
      return;
    }

    let successCount = 0;
    let failCount = 0;

    for (const entry of validEntries) {
      try {
        await addAccount(entry.email || "", entry.refresh_token!);
        successCount++;
      } catch (error) {
        console.error("Import account failed:", error);
        failCount++;
      }
      await new Promise((r) => setTimeout(r, 100));
    }

    if (failCount === 0) {
      showToast(
        t("accounts.import_success", { count: successCount }),
        "success",
      );
    } else if (successCount > 0) {
      showToast(
        t("accounts.import_partial", {
          success: successCount,
          fail: failCount,
        }),
        "warning",
      );
    } else {
      showToast(
        t("accounts.import_fail", { error: "All accounts failed to import" }),
        "error",
      );
    }
  };

  const handleImportJson = async () => {
    if (isTauri()) {
      try {
        const { open } = await import("@tauri-apps/plugin-dialog");
        const selected = await open({
          multiple: false,
          filters: [
            {
              name: "JSON",
              extensions: ["json"],
            },
          ],
        });
        if (!selected || typeof selected !== "string") return;

        const content: string = await invoke("read_text_file", {
          path: selected,
        });
        await processImportData(content);
      } catch (error) {
        console.error("Import failed:", error);
        showToast(t("accounts.import_fail", { error: String(error) }), "error");
      }
    } else {
      // Web 模式: 触发隐藏的 file input
      fileInputRef.current?.click();
    }
  };

  const handleFileChange = async (
    event: React.ChangeEvent<HTMLInputElement>,
  ) => {
    const file = event.target.files?.[0];
    if (!file) return;

    try {
      const content = await file.text();
      await processImportData(content);
    } catch (error) {
      console.error("Import failed:", error);
      showToast(t("accounts.import_fail", { error: String(error) }), "error");
    } finally {
      // Reset:  input,允许重复选择同一文件
      event.target.value = "";
    }
  };

  const handleViewDetails = (accountId: string) => {
    const account = accounts.find((a) => a.id === accountId);
    if (account) {
      setDetailsAccount(account);
    }
  };
  const handleViewDevice = (accountId: string) => {
    const account = accounts.find((a) => a.id === accountId);
    if (account) {
      setDeviceAccount(account);
    }
  };

  const [isPatching, setIsPatching] = useState(false);
  const handleRunPatcher = async () => {
    if (!isTauri()) {
      showToast(t("patcher.desktop_only", "Patcher is only supported in desktop environment"), "warning");
      return;
    }
    setIsPatching(true);
    try {
      const res = await invoke<{ success: boolean; message: string }>("apply_core_engine_patch");
      showToast(res.message, res.success ? "success" : "warning");
    } catch (err) {
      showToast(String(err), "error");
    } finally {
      setIsPatching(false);
    }
  };

  return (
    <div className={`h-full flex flex-col p-4 sm:p-5 gap-4 ${CONTAINER_MAX_WIDTH}`}>
      {/* 测试按钮 - 在最顶部 */}
      <input
        ref={fileInputRef}
        type="file"
        accept=".json,application/json"
        style={{ display: "none" }}
        onChange={handleFileChange}
      />

      {/* Verification Required Banner */}
      <VerificationRequiredBanner accounts={accounts} className="mb-1" />

      {/* Fleet Velocity & Predictive Runway Speedometer Gauge */}
      <FleetVelocityGauge accounts={accounts} currentAccount={currentAccount} className="mb-1" />

      {/* Top toolbar: search, filter, and action buttons (自适应双行布局，防止溢出) */}
      <div className="flex-none flex flex-col 2xl:flex-row 2xl:items-center 2xl:justify-between gap-2.5">
        {/* Row 1: Search and filter view controls */}
        <div className="flex flex-wrap items-center gap-2">
          {/* Search input */}
          <div className="relative flex-none w-36 sm:w-44 lg:w-48 transition-all focus-within:w-56">
            <Search className="absolute left-2.5 top-1/2 transform -translate-y-1/2 w-3.5 h-3.5 text-gray-400 pointer-events-none" />
            <input
              ref={searchInputRef}
              type="text"
              placeholder={t('accounts.search_placeholder')}
              className="w-full pl-8 pr-7 py-1.5 bg-white dark:bg-base-100 text-xs text-gray-900 dark:text-base-content border border-gray-200/80 dark:border-base-300 rounded-lg focus:outline-none focus:ring-2 focus:ring-blue-500/50 focus:border-transparent placeholder:text-gray-400 dark:placeholder:text-gray-500 shadow-2xs transition-all"
              value={searchQuery}
              onChange={(e) => {
                setSearchQuery(e.target.value);
                setCurrentPage(1);
              }}
            />
            {searchQuery && (
              <button
                onClick={() => {
                  setSearchQuery('');
                  setCurrentPage(1);
                  searchInputRef.current?.focus();
                }}
                className="absolute right-2 top-1/2 -translate-y-1/2 text-gray-400 hover:text-gray-600 dark:hover:text-gray-200 p-0.5 rounded-full hover:bg-gray-100 dark:hover:bg-base-200 transition-colors"
                title={t('common.clear', 'Clear')}
              >
                <X className="w-3 h-3" />
              </button>
            )}
          </div>

          {/* Auto-sort and last-used column toggles */}
          <div className="flex gap-1 bg-gray-100/80 dark:bg-base-200 p-1 rounded-xl shrink-0 items-center border border-gray-200/50 dark:border-white/5">
            <button
              className={cn(
                "px-2.5 py-1.5 text-xs font-semibold rounded-lg transition-all flex items-center gap-1.5 shrink-0",
                autoSort
                  ? "bg-white dark:bg-base-100 text-emerald-600 dark:text-emerald-400 shadow-sm ring-1 ring-black/5"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content hover:bg-white/40",
              )}
              onClick={() => setAutoSort(!autoSort)}
              title={t("accounts.auto_sort", "Auto Sort: High 5H Quota First")}
            >
              <ArrowUpDown className="w-3.5 h-3.5" />
              <span className="hidden xl:inline">{t("accounts.auto_sort", "Auto Sort")}</span>
              {autoSort && (
                <span className="w-1.5 h-1.5 rounded-full bg-emerald-500"></span>
              )}
            </button>
            <button
              className={cn(
                "px-2.5 py-1.5 text-xs font-semibold rounded-lg transition-all flex items-center gap-1.5 shrink-0",
                showLastUsed
                  ? "bg-white dark:bg-base-100 text-emerald-700 dark:text-[#93e9be] shadow-sm ring-1 ring-black/5"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content hover:bg-white/40",
              )}
              onClick={() => setShowLastUsed(!showLastUsed)}
              title={t("accounts.show_last_used", "Show Last Used Column")}
            >
              <Clock className="w-3.5 h-3.5" />
              <span className="hidden xl:inline">{t("accounts.table.last_used", "Last Used")}</span>
              {showLastUsed && (
                <span className="w-1.5 h-1.5 rounded-full bg-[#93e9be]"></span>
              )}
            </button>
          </div>

          {/* View mode switcher */}
          <div className="flex gap-1 bg-gray-100 dark:bg-base-200 p-1 rounded-lg shrink-0">
            <button
              className={cn(
                "p-1.5 rounded-md transition-all",
                viewMode === "list"
                  ? "bg-white dark:bg-base-100 text-emerald-700 dark:text-[#93e9be] shadow-sm"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content",
              )}
              onClick={() => setViewMode("list")}
              title={t("accounts.views.list")}
            >
              <List className="w-4 h-4" />
            </button>
            <button
              className={cn(
                "p-1.5 rounded-md transition-all",
                viewMode === "grid"
                  ? "bg-white dark:bg-base-100 text-emerald-700 dark:text-[#93e9be] shadow-sm"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content",
              )}
              onClick={() => setViewMode("grid")}
              title={t("accounts.views.grid")}
            >
              <LayoutGrid className="w-4 h-4" />
            </button>
          </div>

          {/* quota窗口与model族切换控制组 (5H / Weekly & Gemini / Claude) */}
          <div className="flex gap-1 bg-gray-100/80 dark:bg-base-200 p-1 rounded-xl shrink-0 items-center border border-gray-200/50 dark:border-white/5">
            {/* 5H 与 Weekly 窗口切换 */}
            <div className="flex items-center gap-0.5">
              <button
                className={cn(
                  "px-2.5 py-1.5 text-xs font-semibold rounded-lg transition-all flex items-center gap-1 shrink-0",
                  quotaWindow === '5h'
                    ? "bg-white dark:bg-base-100 shadow-sm ring-1 ring-black/5"
                    : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content hover:bg-white/40"
                )}
                style={quotaWindow === '5h' ? { color: 'var(--color-accent)' } : undefined}
                onClick={() => setQuotaWindow('5h')}
                title={t('accounts.quota_window_5h', '5-Hour Rolling Quota')}
              >
                <Clock className="w-3.5 h-3.5" />
                <span>5H</span>
              </button>
              <button
                className={cn(
                  "px-2.5 py-1.5 text-xs font-semibold rounded-lg transition-all flex items-center gap-1 shrink-0",
                  quotaWindow === 'weekly'
                    ? "bg-white dark:bg-base-100 shadow-sm ring-1 ring-black/5"
                    : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content hover:bg-white/40"
                )}
                style={quotaWindow === 'weekly' ? { color: 'var(--color-accent)' } : undefined}
                onClick={() => setQuotaWindow('weekly')}
                title={t('accounts.quota_window_weekly', '7-Day Weekly Quota')}
              >
                <Calendar className="w-3.5 h-3.5" />
                <span>{t('accounts.quota_window_weekly_short', 'Weekly')}</span>
              </button>
            </div>

            <div className="w-px h-3.5 bg-gray-300 dark:bg-gray-700/80 mx-0.5 shrink-0" />
            {/* Gemini / Claude model提供商切换 */}
            <div className="flex items-center gap-0.5">
              <button
                className={cn(
                  "px-2.5 py-1.5 text-xs font-semibold rounded-lg transition-all flex items-center gap-1.5 shrink-0",
                  quotaProvider === 'gemini'
                    ? "bg-white dark:bg-base-100 text-emerald-600 dark:text-emerald-400 shadow-sm ring-1 ring-black/5"
                    : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content hover:bg-white/40"
                )}
                onClick={() => setQuotaProvider('gemini')}
                title={t('accounts.provider_gemini_tooltip', 'Gemini Quota & Reset Timers')}
              >
                <Bot className="w-3.5 h-3.5 text-emerald-500 dark:text-[#93e9be]" />
                <span className="hidden xl:inline font-medium">Gemini</span>
                {quotaProvider === 'gemini' && (
                  <span className="w-1.5 h-1.5 rounded-full bg-emerald-500"></span>
                )}
              </button>
              <button
                className={cn(
                  "px-2.5 py-1.5 text-xs font-semibold rounded-lg transition-all flex items-center gap-1.5 shrink-0",
                  quotaProvider === 'claude'
                    ? "bg-white dark:bg-base-100 text-indigo-600 dark:text-indigo-400 shadow-sm ring-1 ring-black/5"
                    : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content hover:bg-white/40"
                )}
                onClick={() => setQuotaProvider('claude')}
                title={t('accounts.provider_claude_tooltip', 'Claude Quota & Reset Timers')}
              >
                <Sparkles className="w-3.5 h-3.5 text-indigo-500" />
                <span className="hidden xl:inline font-medium">Claude</span>
                {quotaProvider === 'claude' && (
                  <span className="w-1.5 h-1.5 rounded-full bg-indigo-500"></span>
                )}
              </button>
            </div>
          </div>

          {/* 过滤按钮组 */}
          <div className="flex gap-0.5 bg-gray-100/80 dark:bg-base-200 p-1 rounded-xl border border-gray-200/50 dark:border-white/5 shrink-0">
            {/* all */}
            <button
              className={cn(
                "px-2 md:px-3 py-1.5 rounded-lg text-[11px] font-semibold transition-all flex items-center gap-1 md:gap-1.5 whitespace-nowrap shrink-0",
                filter === 'all'
                  ? "bg-white dark:bg-base-100 text-emerald-700 dark:text-[#93e9be] shadow-sm ring-1 ring-black/5"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content hover:bg-white/40"
              )}
              onClick={() => setFilter('all')}
              title={`${t('accounts.all')} (${filterCounts.all})`}
            >
              <span className="hidden sm:inline">{t('accounts.all')}</span>
              <span className={cn(
                "px-1.5 py-0.5 rounded-md text-[10px] font-bold transition-colors",
                filter === 'all'
                  ? "bg-[#93e9be]/20 text-emerald-700 dark:text-[#93e9be]"
                  : "bg-gray-200 dark:bg-gray-700 text-gray-500 dark:text-gray-400"
              )}>
                {filterCounts.all}
              </span>
            </button>

            {/* PRO */}
            <button
              className={cn(
                "px-2 md:px-3 py-1.5 rounded-lg text-[11px] font-semibold transition-all flex items-center gap-1 md:gap-1.5 whitespace-nowrap shrink-0",
                filter === 'pro'
                  ? "bg-white dark:bg-base-100 text-emerald-700 dark:text-[#93e9be] shadow-sm ring-1 ring-black/5"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content hover:bg-white/40"
              )}
              onClick={() => setFilter('pro')}
              title={`${t('accounts.pro')} (${filterCounts.pro})`}
            >
              <span className="hidden sm:inline">{t('accounts.pro')}</span>
              <span className={cn(
                "px-1.5 py-0.5 rounded-md text-[10px] font-bold transition-colors",
                filter === 'pro'
                  ? "bg-[#93e9be]/20 text-emerald-700 dark:text-[#93e9be]"
                  : "bg-gray-200 dark:bg-gray-700 text-gray-500 dark:text-gray-400"
              )}>
                {filterCounts.pro}
              </span>
            </button>

            {/* ULTRA */}
            <button
              className={cn(
                "px-2 md:px-3 py-1.5 rounded-lg text-[11px] font-semibold transition-all flex items-center gap-1 md:gap-1.5 whitespace-nowrap shrink-0",
                filter === 'ultra'
                  ? "bg-white dark:bg-base-100 text-emerald-700 dark:text-[#93e9be] shadow-sm ring-1 ring-black/5"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content hover:bg-white/40"
              )}
              onClick={() => setFilter('ultra')}
              title={`${t('accounts.ultra')} (${filterCounts.ultra})`}
            >
              <span className="hidden sm:inline">{t('accounts.ultra')}</span>
              <span className={cn(
                "px-1.5 py-0.5 rounded-md text-[10px] font-bold transition-colors",
                filter === 'ultra'
                  ? "bg-[#93e9be]/20 text-emerald-700 dark:text-[#93e9be]"
                  : "bg-gray-200 dark:bg-gray-700 text-gray-500 dark:text-gray-400"
              )}>
                {filterCounts.ultra}
              </span>
            </button>

            {/* FREE */}
            <button
              className={cn(
                "px-2 md:px-3 py-1.5 rounded-lg text-[11px] font-semibold transition-all flex items-center gap-1 md:gap-1.5 whitespace-nowrap shrink-0",
                filter === 'free'
                  ? "bg-white dark:bg-base-100 text-emerald-700 dark:text-[#93e9be] shadow-sm ring-1 ring-black/5"
                  : "text-gray-500 dark:text-gray-400 hover:text-gray-900 dark:hover:text-base-content hover:bg-white/40"
              )}
              onClick={() => setFilter('free')}
              title={`${t('accounts.free')} (${filterCounts.free})`}
            >
              <span className="hidden sm:inline">{t('accounts.free')}</span>
              <span className={cn(
                "px-1.5 py-0.5 rounded-md text-[10px] font-bold transition-colors",
                filter === 'free'
                  ? "bg-[#93e9be]/20 text-emerald-700 dark:text-[#93e9be]"
                  : "bg-gray-200 dark:bg-gray-700 text-gray-500 dark:text-gray-400"
              )}>
                {filterCounts.free}
              </span>
            </button>
          </div>
        </div>

        {/* 第二行: Action buttons组与data新鲜度status */}
        <div className="flex flex-wrap items-center justify-between gap-2">
          {/* 左侧Action buttons组 */}
          <div className="flex flex-wrap items-center gap-1.5">
            <AddAccountDialog onAdd={handleAddAccount} showText={false} />
            <button
              type="button"
              onClick={() => { setShowProjectsPanel((v) => !v); fetchProjects(168, true); }}
              className={cn("px-2.5 py-1.5 rounded-lg text-xs font-semibold border transition-all flex items-center gap-1.5 cursor-pointer", (showProjectsPanel || selectedProjectFilter) ? "shadow-sm" : "bg-white dark:bg-base-100 border-gray-200 dark:border-base-300 text-gray-600 dark:text-gray-300 hover:bg-gray-50 dark:hover:bg-base-200")}
              style={(showProjectsPanel || selectedProjectFilter) ? { backgroundColor: 'var(--color-badge-bg)', borderColor: 'var(--color-badge-border)', color: 'var(--color-accent)' } : undefined}
              title={t('accounts.toggle_active_projects', 'Show Active Projects & Filter by Project')}
            >
              <FolderGit2 className="w-3.5 h-3.5" />
              <span className="hidden sm:inline">{t('accounts.projects_btn', 'Projects')}</span>
              {activeProjects.length > 0 && <span className="px-1 rounded text-[10px] font-bold bg-black/10 dark:bg-white/10">{activeProjects.length}</span>}
            </button>

            {selectedIds.size > 0 && (
              <>
                <button
                  className="px-2.5 py-2 bg-red-500 text-white text-xs font-medium rounded-lg hover:bg-red-600 transition-colors flex items-center gap-1.5 shadow-sm"
                  onClick={handleBatchDelete}
                  title={t("accounts.delete_selected", {
                    count: selectedIds.size,
                  })}
                >
                  <Trash2 className="w-3.5 h-3.5" />
                  <span className="hidden xl:inline">
                    {t("accounts.delete_selected", { count: selectedIds.size })}
                  </span>
                </button>
                <button
                  className="px-2.5 py-2 bg-orange-500 text-white text-xs font-medium rounded-lg hover:bg-orange-600 transition-colors flex items-center gap-1.5 shadow-sm"
                  onClick={() => handleBatchToggleProxy(false)}
                  title={t("accounts.disable_proxy_selected", {
                    count: selectedIds.size,
                  })}
                >
                  <ToggleLeft className="w-3.5 h-3.5" />
                  <span className="hidden xl:inline">
                    {t("accounts.disable_proxy_selected", {
                      count: selectedIds.size,
                    })}
                  </span>
                </button>
                <button
                  className="px-2.5 py-2 bg-green-500 text-white text-xs font-medium rounded-lg hover:bg-green-600 transition-colors flex items-center gap-1.5 shadow-sm"
                  onClick={() => handleBatchToggleProxy(true)}
                  title={t("accounts.enable_proxy_selected", {
                    count: selectedIds.size,
                  })}
                >
                  <ToggleRight className="w-3.5 h-3.5" />
                  <span className="hidden xl:inline">
                    {t("accounts.enable_proxy_selected", {
                      count: selectedIds.size,
                    })}
                  </span>
                </button>
              </>
            )}

            {isRefreshing ? (
              <button
                className="px-2.5 py-2 bg-rose-600 hover:bg-rose-700 text-white text-xs font-medium rounded-lg transition-all flex items-center gap-1.5 shadow-sm animate-pulse"
                onClick={handleStopRefresh}
                title={t("accounts.stop_refresh", "Stop Refresh")}
              >
                <Square className="w-3.5 h-3.5 fill-current" />
                <span className="hidden xl:inline">
                  {t("accounts.stop_refresh", "Stop Refresh")}
                </span>
              </button>
            ) : (
              <button
                disabled={refreshCooldown > 0}
                className={cn(
                  "px-2.5 py-2 text-white text-xs font-medium rounded-lg transition-all flex items-center gap-1.5 shadow-sm",
                  refreshCooldown > 0 
                    ? "bg-gray-400 dark:bg-gray-600 cursor-not-allowed opacity-80" 
                    : "bg-emerald-600 hover:bg-emerald-700 dark:bg-[#129a5f] dark:hover:bg-emerald-600 active:scale-95"
                )}
                onClick={handleRefreshClick}
                title={
                  refreshCooldown > 0
                    ? t("accounts.sync_freshness.cooldown_active", { seconds: refreshCooldown, defaultValue: `Cooldown: ${refreshCooldown}s` })
                    : selectedIds.size > 0
                      ? t("accounts.refresh_selected", { count: selectedIds.size })
                      : t("accounts.refresh_all")
                }
              >
                <RefreshCw className={cn("w-3.5 h-3.5", refreshCooldown > 0 && "opacity-70")} />
                <span className="hidden xl:inline">
                  {refreshCooldown > 0
                    ? `${refreshCooldown}s`
                    : selectedIds.size > 0
                      ? t("accounts.refresh_selected", { count: selectedIds.size })
                      : t("accounts.refresh_all")}
                </span>
              </button>
            )}

            <button
              className={`px-2.5 py-2 bg-orange-500 text-white text-xs font-medium rounded-lg hover:bg-orange-600 transition-colors flex items-center gap-1.5 shadow-sm ${isWarmuping ? "opacity-70 cursor-not-allowed" : ""}`}
              onClick={() => setIsWarmupConfirmOpen(true)}
              disabled={isWarmuping}
              title={
                selectedIds.size > 0
                  ? t("accounts.warmup_selected", { count: selectedIds.size })
                  : t("accounts.warmup_all", "Warm Up All Accounts")
              }
            >
              <Sparkles
                className={`w-3.5 h-3.5 ${isWarmuping ? "animate-pulse" : ""}`}
              />
              <span className="hidden xl:inline">
                {isWarmuping
                  ? t("common.loading")
                  : selectedIds.size > 0
                    ? t("accounts.warmup_selected", { count: selectedIds.size })
                    : t("accounts.warmup_all", "Warm Up All")}
              </span>
            </button>

            <button
              type="button"
              onClick={async () => {
                try {
                  await toggleAutoWarm();
                  showToast(
                    !isAutoWarmEnabled
                      ? t('settings.warmup.enabled_toast', 'Auto-Warm enabled')
                      : t('settings.warmup.disabled_toast', 'Auto-Warm disabled'),
                    'info'
                  );
                } catch (err) {
                  showToast(String(err), 'error');
                }
              }}
              className={cn(
                "px-2.5 py-1.5 text-xs font-semibold rounded-lg transition-all flex items-center gap-1.5 border cursor-pointer active:scale-95 shadow-xs select-none",
                isAutoWarmEnabled
                  ? "bg-orange-500/10 hover:bg-orange-500/20 text-orange-600 dark:text-orange-400 border-orange-500/30"
                  : "bg-gray-100 dark:bg-base-200 hover:bg-gray-200 dark:hover:bg-base-300 text-gray-500 dark:text-gray-400 border-gray-200 dark:border-base-300"
              )}
              title={t('settings.warmup.title', 'Auto-Warm (100% Quota Recovery Warmup)')}
            >
              <Sparkles className={cn("w-3.5 h-3.5", isAutoWarmEnabled ? "text-orange-500 fill-orange-500/20" : "text-gray-400")} />
              <span className="font-semibold">
                {t('accounts.page.auto_warm', "Auto-Warm")}
              </span>
              <span className={cn(
                "text-[10px] font-bold px-1.5 py-0.5 rounded uppercase tracking-wider",
                isAutoWarmEnabled ? "bg-orange-500 text-white" : "bg-gray-300 dark:bg-gray-700 text-gray-600 dark:text-gray-300"
              )}>
                {isAutoWarmEnabled ? t('accounts.page.on', "ON") : t('accounts.page.off', "OFF")}
              </span>
              <span className={cn(
                "w-2 h-2 rounded-full",
                isAutoWarmEnabled ? "bg-orange-500 animate-pulse shadow-[0_0_6px_rgba(249,115,22,0.8)]" : "bg-gray-400"
              )} />
            </button>

            <label className="flex items-center gap-2 cursor-pointer select-none px-2 py-2 border border-transparent hover:bg-gray-100 dark:hover:bg-base-200 rounded-lg transition-colors" title={t('accounts.show_all_quotas')}>
              <span className="text-xs font-medium text-gray-600 dark:text-gray-300 hidden xl:inline">
                {t('accounts.show_all_quotas')}
              </span>
              <input
                type="checkbox"
                className="toggle toggle-xs toggle-primary"
                checked={showAllQuotas}
                onChange={toggleShowAllQuotas}
              />
            </label>

            <div className="w-px h-4 bg-gray-200 dark:bg-gray-700 self-center mx-1 shrink-0"></div>

            <button
              className="px-2.5 py-2 border border-gray-200 dark:border-base-300 text-gray-700 dark:text-gray-300 text-xs font-medium rounded-lg hover:bg-gray-50 dark:hover:bg-base-200 transition-colors flex items-center gap-1.5"
              onClick={handleImportJson}
              title={t("accounts.import_json")}
            >
              <Upload className="w-3.5 h-3.5" />
              <span className="hidden xl:inline">
                {t("accounts.import_json")}
              </span>
            </button>

            <button
              className="px-2.5 py-2 border border-gray-200 dark:border-base-300 text-gray-700 dark:text-gray-300 text-xs font-medium rounded-lg hover:bg-gray-50 dark:hover:bg-base-200 transition-colors flex items-center gap-1.5"
              onClick={handleExport}
              title={
                selectedIds.size > 0
                  ? t("accounts.export_selected", { count: selectedIds.size })
                  : t("common.export")
              }
            >
              <Download className="w-3.5 h-3.5" />
              <span className="hidden xl:inline">
                {selectedIds.size > 0
                  ? t("accounts.export_selected", { count: selectedIds.size })
                  : t("common.export")}
              </span>
            </button>

            <button
              className="px-2.5 py-2 border border-amber-500/30 text-amber-600 dark:text-amber-400 text-xs font-medium rounded-lg hover:bg-amber-500/10 transition-colors flex items-center gap-1.5"
              onClick={handleRunPatcher}
              disabled={isPatching}
              title={t("patcher.tooltip", "Bypass Region Block for Antigravity IDE")}
            >
              <Wrench className={cn("w-3.5 h-3.5", isPatching && "animate-spin")} />
              <span className="hidden xl:inline">
                {isPatching ? t("patcher.patching", "Patching...") : t("patcher.btn", "Bypass Region Block")}
              </span>
            </button>
          </div>

          {/* 右侧: data新鲜度指示器 (Data Freshness Indicator) */}
          <div 
            className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg bg-gray-100/90 dark:bg-slate-800/90 border border-gray-200/60 dark:border-slate-600/40 text-[11px] font-medium text-gray-500 dark:text-slate-300 select-none shadow-2xs shrink-0 ml-auto"
            title={t("accounts.sync_freshness.tooltip", "Live status verified against Google Cloud Code upstream")}
          >
            <span className={cn(
              "w-2 h-2 rounded-full transition-all duration-300",
              isRefreshing ? "bg-amber-400 animate-ping" : 
              getFreshnessDisplay().minutes <= 5 ? "bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.6)]" : 
              getFreshnessDisplay().minutes <= 15 ? "bg-sky-400" : "bg-gray-400"
            )} />
            <span className="font-mono text-[10px] text-gray-600 dark:text-slate-200 font-semibold whitespace-nowrap">
              {getFreshnessDisplay().text}
            </span>
          </div>
        </div>
      </div>

      <ReauthAccountModal />

      <IdeHubRecoveryBanner />
      <ActiveIsolatedSlotsBar
        accounts={accounts}
        selectedProjectFilter={selectedProjectFilter}
        onSelectProjectFilter={(pf) => { setSelectedProjectFilter(pf); setCurrentPage(1); }}
        onSelectAccountEmail={(email) => { setSearchQuery((prev) => prev.toLowerCase() === email.toLowerCase() ? '' : email); setCurrentPage(1); }}
        showProjectsPanel={showProjectsPanel}
        onCloseProjectsPanel={() => setShowProjectsPanel(false)}
      />

      {/* Account list content area */}
      <div className="flex-1 min-h-0 relative" ref={containerRef}>
        {viewMode === "list" ? (
          <div className="h-full bg-white dark:bg-base-100 rounded-2xl shadow-sm border border-gray-100 dark:border-base-200 flex flex-col overflow-hidden">
            <div className="flex-1 overflow-y-auto overflow-x-hidden">
              <AccountTable
                accounts={paginatedAccounts}
                selectedIds={selectedIds}
                refreshingIds={refreshingIds}
                onToggleSelect={handleToggleSelect}
                onToggleAll={handleToggleAll}
                currentAccountId={currentAccount?.id || null}
                switchingAccountId={switchingAccountId}
                switchingTarget={switchingTarget}
                onSwitch={handleSwitch}
                onRefresh={handleRefresh}
                onViewDevice={handleViewDevice}
                onViewDetails={handleViewDetails}
                onExport={handleExportOne}
                onDelete={handleDelete}
                onToggleProxy={(id) =>
                  handleToggleProxy(
                    id,
                    !!accounts.find((a) => a.id === id)?.proxy_disabled,
                  )
                }
                onReorder={reorderAccounts}
                onWarmup={handleWarmup}
                onUpdateLabel={handleUpdateLabel}
                onViewError={(id: string) => setErrorAccountId(id)}
                quotaWindow={quotaWindow}
                quotaProvider={quotaProvider}
                showLastUsed={showLastUsed}
                autoSort={autoSort}
                accountFamilyMap={accountFamilyMap}
              />
            </div>
          </div>
        ) : (
          <div className="h-full overflow-y-auto">
            <AccountGrid
              accounts={paginatedAccounts}
              selectedIds={selectedIds}
              refreshingIds={refreshingIds}
              onToggleSelect={handleToggleSelect}
              currentAccountId={currentAccount?.id || null}
              switchingAccountId={switchingAccountId}
              switchingTarget={switchingTarget}
              onSwitch={handleSwitch}
              onRefresh={handleRefresh}
              onViewDevice={handleViewDevice}
              onViewDetails={handleViewDetails}
              onExport={handleExportOne}
              onDelete={handleDelete}
              onToggleProxy={(id) =>
                handleToggleProxy(
                  id,
                  !!accounts.find((a) => a.id === id)?.proxy_disabled,
                )
              }
              onWarmup={handleWarmup}
              onUpdateLabel={handleUpdateLabel}
              onViewError={(id: string) => setErrorAccountId(id)}
              quotaWindow={quotaWindow}
              quotaProvider={quotaProvider}
              accountFamilyMap={accountFamilyMap}
            />
          </div>
        )}
      </div>

      {/* 极简分页 - none边框浮动样式 */}
      {filteredAccounts.length > 0 && (
        <div className="flex-none">
          <Pagination
            currentPage={currentPage}
            totalPages={Math.ceil(filteredAccounts.length / ITEMS_PER_PAGE)}
            onPageChange={handlePageChange}
            totalItems={filteredAccounts.length}
            itemsPerPage={ITEMS_PER_PAGE}
            onPageSizeChange={(newSize) => {
              setLocalPageSize(newSize);
              setCurrentPage(1); // Reset: 到第一页
            }}
            pageSizeOptions={[10, 20, 50, 100]}
          />
        </div>
      )}

      <AccountDetailsDialog
        account={detailsAccount}
        onClose={() => setDetailsAccount(null)}
        onViewError={() => {
          if (detailsAccount) {
            setErrorAccountId(detailsAccount.id);
          }
        }}
      />
      <DeviceFingerprintDialog
        account={deviceAccount}
        onClose={() => setDeviceAccount(null)}
      />

      <ModalDialog
        isOpen={!!deleteConfirmId || isBatchDelete}
        title={
          isBatchDelete
            ? t("accounts.dialog.batch_delete_title")
            : t("accounts.dialog.delete_title")
        }
        message={
          isBatchDelete
            ? t("accounts.dialog.batch_delete_msg", { count: selectedIds.size })
            : t("accounts.dialog.delete_msg")
        }
        type="confirm"
        confirmText={t("common.delete")}
        isDestructive={true}
        onConfirm={isBatchDelete ? executeBatchDelete : executeDelete}
        onCancel={() => {
          setDeleteConfirmId(null);
          setIsBatchDelete(false);
        }}
      />

      <ModalDialog
        isOpen={isRefreshConfirmOpen}
        title={
          selectedIds.size > 0
            ? t("accounts.dialog.batch_refresh_title")
            : t("accounts.dialog.refresh_all_title", "Refresh All Accounts Quota")
        }
        message={
          selectedIds.size > 0
            ? t("accounts.dialog.batch_refresh_msg", {
              count: selectedIds.size,
            })
            : t("accounts.dialog.refresh_all_msg", "Are you sure you want to refresh quota for all accounts? This may take some time.")
        }
        type="confirm"
        confirmText={t("common.refresh")}
        isDestructive={false}
        onConfirm={executeRefresh}
        onCancel={() => setIsRefreshConfirmOpen(false)}
      />

      {toggleProxyConfirm && (
        <ModalDialog
          isOpen={!!toggleProxyConfirm}
          onCancel={() => setToggleProxyConfirm(null)}
          onConfirm={executeToggleProxy}
          title={
            toggleProxyConfirm.enable
              ? t("accounts.dialog.enable_proxy_title")
              : t("accounts.dialog.disable_proxy_title")
          }
          message={
            toggleProxyConfirm.enable
              ? t("accounts.dialog.enable_proxy_msg")
              : t("accounts.dialog.disable_proxy_msg")
          }
        />
      )}

      <ModalDialog
        isOpen={isWarmupConfirmOpen}
        title={
          selectedIds.size > 0
            ? t("accounts.dialog.batch_warmup_title", "Batch Manual Warmup")
            : t("accounts.dialog.warmup_all_title", "Full Manual Warmup")
        }
        message={
          selectedIds.size > 0
            ? t(
              "accounts.dialog.batch_warmup_msg",
              { count: selectedIds.size, defaultValue: "Are you sure you want to trigger warmup for {{count}} selected accounts?" },
            )
            : t(
              "accounts.dialog.warmup_all_msg",
              { defaultValue: "Trigger warmup for all eligible accounts? This sends minimal traffic to Google services." },
            )
        }
        type="confirm"
        confirmText={t("accounts.warmup_now", "Warm Up Now")}
        isDestructive={false}
        onConfirm={handleWarmupAll}
        onCancel={() => setIsWarmupConfirmOpen(false)}
      />


      {/* accounterror详情弹窗 */}
      <AccountErrorDialog
        account={accounts.find(a => a.id === errorAccountId) || null}
        onClose={() => setErrorAccountId(null)}
      />
    </div>
  );
}

export default Accounts;
