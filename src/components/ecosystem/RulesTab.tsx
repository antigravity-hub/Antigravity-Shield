/**
 * Antigravity Shield — AI Proxy & Fleet Management Engine
 * Repository: https://github.com/antigravity-hub/Antigravity-Shield
 */
import React, { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { motion, AnimatePresence } from 'framer-motion';
import {
  FileText,
  Plus,
  Edit3,
  Trash2,
  X,
  FileCode2,
  FolderGit2,
  Globe2,
  Zap,
  ShieldCheck,
  Cpu,
  HardDrive,
} from 'lucide-react';
import { useEcosystemStore } from '../../stores/useEcosystemStore';
import { RuleItem } from '../../types/ecosystem';

type RuleScopeFilter = 'all' | 'global' | 'workspace' | 'disabled';

export const RulesTab: React.FC = () => {
  const { t } = useTranslation();
  const { rules, searchQuery, saveRule, toggleRule, deleteRule, loadAll } = useEcosystemStore();

  const [scopeFilter, setScopeFilter] = useState<RuleScopeFilter>('all');
  const [editingRule, setEditingRule] = useState<RuleItem | null>(null);
  const [isCreateOpen, setIsCreateOpen] = useState(false);
  const [newRule, setNewRule] = useState<{
    title: string;
    fileName: string;
    scope: 'global' | 'workspace';
    trigger: 'always_on' | 'model_decision';
    description: string;
    content: string;
  }>({
    title: '',
    fileName: 'custom-rule.md',
    scope: 'global',
    trigger: 'always_on',
    description: '',
    content: '# Custom Agent Rules\n- Maintain documentation integrity\n- High signal-to-noise ratio',
  });

  useEffect(() => {
    if (rules.length === 0) {
      loadAll();
    }
  }, [rules.length, loadAll]);

  const activeRules = rules.filter((r) => r.isEnabled);
  const alwaysOnTokens = activeRules
    .filter((r) => r.trigger === 'always_on')
    .reduce((acc, r) => acc + (r.estimatedTokens || Math.max(1, Math.round(r.content.length / 4))), 0);
  const totalBytes = activeRules.reduce((acc, r) => acc + (r.sizeBytes || r.content.length), 0);

  const filteredRules = rules.filter((item) => {
    const matchesSearch =
      searchQuery.trim() === '' ||
      item.title.toLowerCase().includes(searchQuery.toLowerCase()) ||
      item.description.toLowerCase().includes(searchQuery.toLowerCase()) ||
      item.fileName.toLowerCase().includes(searchQuery.toLowerCase()) ||
      item.path.toLowerCase().includes(searchQuery.toLowerCase());

    if (!matchesSearch) return false;
    if (scopeFilter === 'global') return item.scope === 'global';
    if (scopeFilter === 'workspace') return item.scope === 'workspace';
    if (scopeFilter === 'disabled') return !item.isEnabled;
    return true;
  });

  const handleCreateSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newRule.title.trim()) return;

    const payload: RuleItem = {
      id: `rule-${Date.now()}`,
      title: newRule.title.trim(),
      fileName: newRule.fileName,
      path:
        newRule.scope === 'global'
          ? `~/.gemini/config/rules/${newRule.fileName}`
          : `./.agents/rules/${newRule.fileName}`,
      scope: newRule.scope,
      trigger: newRule.trigger,
      description: newRule.description.trim(),
      content: newRule.content,
      isEnabled: true,
      updatedAt: new Date().toISOString().split('T')[0],
    };

    await saveRule(payload);
    setIsCreateOpen(false);
    setNewRule({
      title: '',
      fileName: 'custom-rule.md',
      scope: 'global',
      trigger: 'always_on',
      description: '',
      content: '# Custom Agent Rules\n',
    });
  };

  return (
    <div className="space-y-6">
      {/* Smart Context Telemetry & Filter Bar */}
      <div className="p-4 sm:p-5 rounded-2xl border border-slate-200/80 dark:border-slate-800/80 bg-white/70 dark:bg-slate-900/60 backdrop-blur-xl shadow-xs space-y-4">
        <div className="flex flex-col lg:flex-row lg:items-center justify-between gap-4">
          <div className="flex flex-wrap items-center gap-2.5 text-xs">
            <span className="font-semibold text-slate-700 dark:text-slate-200">
              {activeRules.length} {t('ecosystem.rules.active_rule_guidelines_applied', 'active rule guidelines applied')}
            </span>

            <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-slate-100/90 dark:bg-slate-800/80 border border-slate-200/70 dark:border-slate-700/60 font-mono text-[11px] text-slate-600 dark:text-slate-300">
              <Cpu className="w-3.5 h-3.5" style={{ color: 'var(--color-accent)' }} />
              <span>~{alwaysOnTokens.toLocaleString()} always-on tokens</span>
            </span>

            <span className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-slate-100/90 dark:bg-slate-800/80 border border-slate-200/70 dark:border-slate-700/60 font-mono text-[11px] text-slate-600 dark:text-slate-300">
              <HardDrive className="w-3.5 h-3.5 text-slate-400" />
              <span>{(totalBytes / 1024).toFixed(1)} KB</span>
            </span>
          </div>

          <button
            onClick={() => setIsCreateOpen(true)}
            className="flex items-center gap-2 px-3.5 py-1.5 rounded-xl text-white font-medium text-xs shadow-md active:scale-95 transition-all self-start lg:self-auto"
            style={{
              background: 'linear-gradient(135deg, var(--color-primary-btn), var(--color-accent))',
              boxShadow: '0 4px 12px var(--color-accent-glow)',
            }}
          >
            <Plus className="w-3.5 h-3.5" />
            <span>{t('ecosystem.rules.create', 'Add Instruction Rule')}</span>
          </button>
        </div>

        {/* Scope Filter Pills */}
        <div className="flex flex-wrap items-center gap-2 pt-2 border-t border-slate-200/60 dark:border-slate-800/60">
          {([
            { id: 'all', label: `All (${rules.length})` },
            { id: 'global', label: `Global (${rules.filter((r) => r.scope === 'global').length})` },
            { id: 'workspace', label: `Workspace (${rules.filter((r) => r.scope === 'workspace').length})` },
            { id: 'disabled', label: `Disabled (${rules.filter((r) => !r.isEnabled).length})` },
          ] as const).map((pill) => {
            const active = scopeFilter === pill.id;
            return (
              <button
                key={pill.id}
                onClick={() => setScopeFilter(pill.id)}
                className={`px-3 py-1 rounded-lg text-xs font-medium transition-all border ${
                  active
                    ? 'shadow-xs'
                    : 'bg-slate-100/70 dark:bg-slate-800/50 text-slate-600 dark:text-slate-400 border-transparent hover:bg-slate-200/70 dark:hover:bg-slate-800'
                }`}
                style={
                  active
                    ? {
                        backgroundColor: 'var(--color-badge-bg)',
                        color: 'var(--color-accent)',
                        borderColor: 'var(--color-badge-border)',
                      }
                    : undefined
                }
              >
                {pill.label}
              </button>
            );
          })}
        </div>
      </div>

      {/* Rules Grid or Genuine Empty State */}
      {filteredRules.length === 0 ? (
        <div className="p-10 rounded-2xl border border-dashed border-slate-300 dark:border-slate-700/80 bg-white/40 dark:bg-slate-900/30 text-center space-y-2">
          <FileText className="w-8 h-8 mx-auto text-slate-400" />
          <p className="text-sm font-semibold text-slate-700 dark:text-slate-200">
            No instruction rules found on disk for this filter
          </p>
          <p className="text-xs text-slate-500 dark:text-slate-400">
            Scanned ~/.gemini/GEMINI.md, ~/.gemini/config/rules/*.md, and workspace AGENTS.md / .agents/rules/
          </p>
        </div>
      ) : (
        <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-4">
          {filteredRules.map((rule) => {
            const estTokens = rule.estimatedTokens || Math.max(1, Math.round(rule.content.length / 4));
            return (
              <div
                key={rule.id}
                className={`group relative flex flex-col justify-between p-4 rounded-2xl border border-slate-200/80 dark:border-slate-800/80 bg-white/70 dark:bg-slate-900/60 backdrop-blur-xl shadow-xs hover:shadow-md hover:border-[var(--color-accent)] transition-all duration-200 ${
                  !rule.isEnabled ? 'opacity-65' : ''
                }`}
              >
                <div>
                  {/* Header */}
                  <div className="flex items-start justify-between gap-3 mb-2.5">
                    <div className="flex items-center gap-3 min-w-0">
                      <div
                        className="w-10 h-10 rounded-xl flex items-center justify-center shrink-0 border"
                        style={{
                          backgroundColor: 'var(--color-badge-bg)',
                          color: 'var(--color-accent)',
                          borderColor: 'var(--color-badge-border)',
                        }}
                      >
                        <FileText className="w-5 h-5" />
                      </div>
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5">
                          <h3 className="text-sm font-bold text-slate-900 dark:text-white truncate">
                            {rule.title}
                          </h3>
                          {rule.isCore && (
                            <span title="Core Constitution File">
                              <ShieldCheck className="w-3.5 h-3.5 shrink-0" style={{ color: 'var(--color-accent)' }} />
                            </span>
                          )}
                        </div>
                        <div className="flex items-center gap-1.5 text-[11px] text-slate-500 dark:text-slate-400 font-mono truncate">
                          <span className="truncate">{rule.fileName}</span>
                        </div>
                      </div>
                    </div>

                    <div className="flex items-center gap-1.5 shrink-0">
                      <span
                        className={`flex items-center gap-1 text-[10px] font-semibold px-2 py-0.5 rounded-full border ${
                          rule.scope === 'global'
                            ? ''
                            : 'bg-purple-500/10 text-purple-600 dark:text-purple-400 border-purple-500/20'
                        }`}
                        style={
                          rule.scope === 'global'
                            ? {
                                backgroundColor: 'var(--color-badge-bg)',
                                color: 'var(--color-accent)',
                                borderColor: 'var(--color-badge-border)',
                              }
                            : undefined
                        }
                      >
                        {rule.scope === 'global' ? (
                          <Globe2 className="w-2.5 h-2.5" />
                        ) : (
                          <FolderGit2 className="w-2.5 h-2.5" />
                        )}
                        <span className="capitalize">{rule.scope}</span>
                      </span>
                    </div>
                  </div>

                  {/* Description */}
                  <p className="text-xs text-slate-600 dark:text-slate-300 line-clamp-3 mb-3 leading-relaxed">
                    {rule.description}
                  </p>

                  {/* Real Path & Telemetry Pills */}
                  <div className="space-y-1.5 mb-3">
                    <div
                      className="text-[10px] font-mono text-slate-500 dark:text-slate-400 truncate px-2 py-1 rounded-lg bg-slate-100/70 dark:bg-slate-800/50"
                      title={rule.path}
                    >
                      {rule.path}
                    </div>
                    <div className="flex flex-wrap items-center justify-between gap-2 text-[10px] text-slate-500 dark:text-slate-400 font-mono">
                      <span className="inline-flex items-center gap-1">
                        <Zap className="w-3 h-3 text-amber-500" />
                        <span>{t('ecosystem.rules.trigger', 'Trigger:')} {rule.trigger}</span>
                      </span>
                      <span>
                        ~{estTokens.toLocaleString()} tok · {rule.lineCount || rule.content.split('\n').length} lines
                      </span>
                    </div>
                  </div>
                </div>

                {/* Actions & Footer */}
                <div className="pt-3 border-t border-slate-100 dark:border-slate-800/60 flex items-center justify-between gap-2">
                  <div className="flex items-center gap-1">
                    <button
                      onClick={() => setEditingRule(rule)}
                      className="flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg text-slate-600 dark:text-slate-300 hover:bg-slate-100 dark:hover:bg-slate-800 text-xs font-medium transition-colors"
                    >
                      <Edit3 className="w-3.5 h-3.5" />
                      <span>{t('common.edit', 'Edit Content')}</span>
                    </button>

                    {!rule.isCore && (
                      <button
                        onClick={() => deleteRule(rule.id)}
                        className="p-1.5 rounded-lg text-slate-400 hover:text-rose-500 hover:bg-rose-500/10 transition-colors"
                        title="Delete rule file"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    )}
                  </div>

                  <label className="flex items-center cursor-pointer select-none">
                    <input
                      type="checkbox"
                      checked={rule.isEnabled}
                      onChange={(e) => toggleRule(rule.id, e.target.checked)}
                      className="sr-only"
                    />
                    <div
                      className={`w-8 h-4.5 rounded-full transition-colors relative ${
                        !rule.isEnabled ? 'bg-slate-300 dark:bg-slate-700' : ''
                      }`}
                      style={rule.isEnabled ? { backgroundColor: 'var(--color-primary-btn)' } : undefined}
                    >
                      <div
                        className={`w-3.5 h-3.5 rounded-full bg-white absolute top-0.5 transition-transform ${
                          rule.isEnabled ? 'left-4' : 'left-0.5'
                        }`}
                      />
                    </div>
                  </label>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Edit Rule Modal */}
      {typeof document !== 'undefined' &&
        createPortal(
          <AnimatePresence>
            {editingRule && (
              <motion.div
                key={`edit-rule-backdrop-${editingRule.id}`}
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                exit={{ opacity: 0 }}
                className="fixed inset-0 z-[100] flex items-center justify-center p-4 bg-black/60 backdrop-blur-sm"
                onClick={() => setEditingRule(null)}
              >
                <motion.div
                  key={`edit-rule-modal-${editingRule.id}`}
                  initial={{ scale: 0.95, opacity: 0 }}
                  animate={{ scale: 1, opacity: 1 }}
                  exit={{ scale: 0.95, opacity: 0 }}
                  onClick={(e) => e.stopPropagation()}
                  className="w-full max-w-3xl bg-white dark:bg-[#09120e] rounded-2xl shadow-2xl border border-slate-200 dark:border-slate-800 overflow-hidden flex flex-col max-h-[88vh]"
                >
                  <div className="flex items-center justify-between px-5 py-3.5 border-b border-slate-200 dark:border-slate-800 bg-slate-50/80 dark:bg-slate-900/60">
                    <div className="flex items-center gap-2 min-w-0">
                      <FileCode2 className="w-5 h-5 shrink-0" style={{ color: 'var(--color-accent)' }} />
                      <div className="min-w-0">
                        <span className="font-bold text-sm text-slate-900 dark:text-white block truncate">
                          {t('ecosystem.rules.edit_rule', 'Edit Rule:')} {editingRule.title}
                        </span>
                        <span className="text-[10px] font-mono text-slate-500 block truncate">
                          {editingRule.path}
                        </span>
                      </div>
                    </div>
                    <button
                      onClick={() => setEditingRule(null)}
                      className="p-1 rounded-lg text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
                    >
                      <X className="w-4 h-4" />
                    </button>
                  </div>

                  <div className="p-4 overflow-y-auto flex-1 space-y-3">
                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                      <div>
                        <label className="text-xs font-medium text-slate-700 dark:text-slate-300 block mb-1">
                          {t('ecosystem.rules.rule_title', 'Rule Title')}
                        </label>
                        <input
                          type="text"
                          value={editingRule.title}
                          onChange={(e) => setEditingRule({ ...editingRule, title: e.target.value })}
                          className="w-full px-3 py-2 rounded-xl text-xs bg-slate-100 dark:bg-slate-900 border border-slate-200 dark:border-slate-800 text-slate-900 dark:text-white"
                        />
                      </div>

                      <div>
                        <label className="text-xs font-medium text-slate-700 dark:text-slate-300 block mb-1">
                          {t('ecosystem.rules.trigger_2', 'Trigger')}
                        </label>
                        <select
                          value={editingRule.trigger}
                          onChange={(e) =>
                            setEditingRule({
                              ...editingRule,
                              trigger: e.target.value as 'always_on' | 'model_decision',
                            })
                          }
                          className="w-full px-3 py-2 rounded-xl text-xs bg-slate-100 dark:bg-slate-900 border border-slate-200 dark:border-slate-800 text-slate-900 dark:text-white"
                        >
                          <option value="always_on">{t('ecosystem.rules.always_on', 'Always On')}</option>
                          <option value="model_decision">{t('ecosystem.rules.model_decision', 'Model Decision')}</option>
                        </select>
                      </div>
                    </div>

                    <div>
                      <div className="flex items-center justify-between mb-1">
                        <label className="text-xs font-medium text-slate-700 dark:text-slate-300">
                          {t('ecosystem.rules.rule_content_markdown', 'Rule Content (Markdown)')}
                        </label>
                        <span className="text-[10px] font-mono text-slate-500">
                          ~{Math.max(1, Math.round(editingRule.content.length / 4)).toLocaleString()} tokens ·{' '}
                          {editingRule.content.split('\n').length} lines
                        </span>
                      </div>
                      <textarea
                        rows={14}
                        value={editingRule.content}
                        onChange={(e) => setEditingRule({ ...editingRule, content: e.target.value })}
                        className="w-full px-3 py-2 rounded-xl font-mono text-xs bg-slate-100 dark:bg-slate-900 border border-slate-200 dark:border-slate-800 text-slate-900 dark:text-white leading-relaxed"
                      />
                    </div>
                  </div>

                  <div className="p-3 border-t border-slate-200 dark:border-slate-800 flex justify-end gap-2">
                    <button
                      onClick={() => setEditingRule(null)}
                      className="px-3.5 py-1.5 rounded-xl text-xs font-medium text-slate-600 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800"
                    >
                      {t('ecosystem.rules.cancel', 'Cancel')}
                    </button>
                    <button
                      onClick={async () => {
                        await saveRule(editingRule);
                        setEditingRule(null);
                      }}
                      className="px-4 py-1.5 rounded-xl text-xs font-semibold text-white shadow-xs transition-all active:scale-95"
                      style={{
                        background: 'linear-gradient(135deg, var(--color-primary-btn), var(--color-accent))',
                        boxShadow: '0 2px 8px var(--color-accent-glow)',
                      }}
                    >
                      {t('ecosystem.rules.save_rule', 'Save Rule')}
                    </button>
                  </div>
                </motion.div>
              </motion.div>
            )}
          </AnimatePresence>,
          document.body
        )}

      {/* Create Rule Modal */}
      {typeof document !== 'undefined' &&
        createPortal(
          <AnimatePresence>
            {isCreateOpen && (
              <motion.div
                key="create-rule-backdrop"
                initial={{ opacity: 0 }}
                animate={{ opacity: 1 }}
                exit={{ opacity: 0 }}
                className="fixed inset-0 z-[100] flex items-center justify-center p-4 bg-black/60 backdrop-blur-sm"
                onClick={() => setIsCreateOpen(false)}
              >
                <motion.div
                  key="create-rule-modal"
                  initial={{ scale: 0.95, opacity: 0 }}
                  animate={{ scale: 1, opacity: 1 }}
                  exit={{ scale: 0.95, opacity: 0 }}
                  onClick={(e) => e.stopPropagation()}
                  className="w-full max-w-xl bg-white dark:bg-[#09120e] rounded-2xl shadow-2xl border border-slate-200 dark:border-slate-800 overflow-hidden flex flex-col"
                >
                  <div className="flex items-center justify-between px-5 py-3.5 border-b border-slate-200 dark:border-slate-800 bg-slate-50/80 dark:bg-slate-900/60">
                    <span className="font-bold text-sm text-slate-900 dark:text-white">
                      {t('ecosystem.rules.add_new_agent_rule', 'Add New Agent Rule')}
                    </span>
                    <button
                      onClick={() => setIsCreateOpen(false)}
                      className="p-1 rounded-lg text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
                    >
                      <X className="w-4 h-4" />
                    </button>
                  </div>

                  <form onSubmit={handleCreateSubmit} className="p-4 space-y-3">
                    <div>
                      <label className="text-xs font-medium text-slate-700 dark:text-slate-300 block mb-1">
                        {t('ecosystem.rules.title', 'Title')}
                      </label>
                      <input
                        type="text"
                        required
                        placeholder={t('ecosystem.rules.e_g_strict_error_handling_guid', 'E.g. Strict Error Handling Guidelines')}
                        value={newRule.title}
                        onChange={(e) => setNewRule({ ...newRule, title: e.target.value })}
                        className="w-full px-3 py-2 rounded-xl text-xs bg-slate-100 dark:bg-slate-900 border border-slate-200 dark:border-slate-800 text-slate-900 dark:text-white"
                      />
                    </div>

                    <div className="grid grid-cols-3 gap-3">
                      <div>
                        <label className="text-xs font-medium text-slate-700 dark:text-slate-300 block mb-1">
                          {t('ecosystem.rules.file_target', 'File Target')}
                        </label>
                        <input
                          type="text"
                          value={newRule.fileName}
                          onChange={(e) => setNewRule({ ...newRule, fileName: e.target.value })}
                          placeholder="custom-rule.md"
                          className="w-full px-3 py-2 rounded-xl text-xs font-mono bg-slate-100 dark:bg-slate-900 border border-slate-200 dark:border-slate-800 text-slate-900 dark:text-white"
                        />
                      </div>

                      <div>
                        <label className="text-xs font-medium text-slate-700 dark:text-slate-300 block mb-1">
                          {t('ecosystem.rules.scope', 'Scope')}
                        </label>
                        <select
                          value={newRule.scope}
                          onChange={(e) => setNewRule({ ...newRule, scope: e.target.value as 'global' | 'workspace' })}
                          className="w-full px-3 py-2 rounded-xl text-xs bg-slate-100 dark:bg-slate-900 border border-slate-200 dark:border-slate-800 text-slate-900 dark:text-white"
                        >
                          <option value="global">{t('ecosystem.rules.global_system', 'Global (System)')}</option>
                          <option value="workspace">{t('ecosystem.rules.workspace_only', 'Workspace Only')}</option>
                        </select>
                      </div>

                      <div>
                        <label className="text-xs font-medium text-slate-700 dark:text-slate-300 block mb-1">
                          {t('ecosystem.rules.trigger_2', 'Trigger')}
                        </label>
                        <select
                          value={newRule.trigger}
                          onChange={(e) => setNewRule({ ...newRule, trigger: e.target.value as 'always_on' | 'model_decision' })}
                          className="w-full px-3 py-2 rounded-xl text-xs bg-slate-100 dark:bg-slate-900 border border-slate-200 dark:border-slate-800 text-slate-900 dark:text-white"
                        >
                          <option value="always_on">{t('ecosystem.rules.always_on', 'Always On')}</option>
                          <option value="model_decision">{t('ecosystem.rules.model_decision', 'Model Decision')}</option>
                        </select>
                      </div>
                    </div>

                    <div>
                      <label className="text-xs font-medium text-slate-700 dark:text-slate-300 block mb-1">
                        {t('ecosystem.rules.instructions_guidelines_conten', 'Instructions / Guidelines Content')}
                      </label>
                      <textarea
                        rows={6}
                        placeholder="# Rule Details..."
                        value={newRule.content}
                        onChange={(e) => setNewRule({ ...newRule, content: e.target.value })}
                        className="w-full px-3 py-2 rounded-xl text-xs font-mono bg-slate-100 dark:bg-slate-900 border border-slate-200 dark:border-slate-800 text-slate-900 dark:text-white"
                      />
                    </div>

                    <div className="flex justify-end gap-2 pt-2 border-t border-slate-200 dark:border-slate-800">
                      <button
                        type="button"
                        onClick={() => setIsCreateOpen(false)}
                        className="px-3.5 py-1.5 rounded-xl text-xs font-medium text-slate-600 dark:text-slate-400 hover:bg-slate-100 dark:hover:bg-slate-800"
                      >
                        {t('ecosystem.rules.cancel_2', 'Cancel')}
                      </button>
                      <button
                        type="submit"
                        className="px-4 py-1.5 rounded-xl text-xs font-semibold text-white shadow-xs transition-all active:scale-95"
                        style={{
                          background: 'linear-gradient(135deg, var(--color-primary-btn), var(--color-accent))',
                          boxShadow: '0 2px 8px var(--color-accent-glow)',
                        }}
                      >
                        {t('ecosystem.rules.create_rule', 'Create Rule')}
                      </button>
                    </div>
                  </form>
                </motion.div>
              </motion.div>
            )}
          </AnimatePresence>,
          document.body
        )}
    </div>
  );
};

export default RulesTab;
