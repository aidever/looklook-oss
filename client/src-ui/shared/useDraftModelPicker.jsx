import { Orchestrators, isOrchestrator } from './Orchestrators.jsx';
import { Brain } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { effortsFor, groupModelOptions } from './chat.js';
import { draftModelChange, readCachedDraftModels, writeCachedDraftModels } from './draftModels.js';
import PopMenu from './PopMenu.jsx';

export function useDraftModelPicker({ client, device, launch, profile, pickModel, form, patch }) {
  const { t } = useTranslation();
  const [modelRefresh, refreshModels] = useState(0);
  const [loadingModels, setLoadingModels] = useState(true);
  const [models, setModels] = useState(() => (pickModel ? readCachedDraftModels(device, launch, profile)?.data ?? null : null));
  useEffect(() => {
    if (!pickModel) {
      setModels(null);
      return undefined;
    }
    const cached = readCachedDraftModels(device, launch, profile);
    // 切换助手 / 设备 / 账号时命中缓存直接展示，未命中先清空，避免不同账号之间串列表
    setModels(cached?.data ?? null);
    if (cached?.fresh && launch !== 'claude' && launch !== 'agy' && !modelRefresh) {
      setLoadingModels(false);
      return undefined;
    }
    setLoadingModels(true);
    let live = true;
    client
      .get(`/draft/models?agent=${launch}${profile ? `&profile=${encodeURIComponent(profile)}` : ''}`)
      .then((r) => {
        if (!live || !r) return;
        setModels(r);
        writeCachedDraftModels(device, launch, profile, r);
      })
      .catch(() => {})
      .finally(() => { if (live) setLoadingModels(false); });
    return () => {
      live = false;
    };
  }, [pickModel, launch, device, profile, modelRefresh]);
  // 上次选的（这个账号现在用不了的电脑那边已经去掉了）
  const last = models?.last ?? null;
  // 只记手选值。空字符串表示明确选回默认，缺少字段才跟随服务端。
  const profileKey = profile ?? '';
  const choice = form.models?.[profileKey] ?? {};
  const modelTouched = typeof choice.model === 'string';
  const effortTouched = typeof choice.effort === 'string';
  const model = modelTouched ? choice.model : last?.model ?? '';
  const selectedEffort = effortTouched ? choice.effort : modelTouched ? '' : last?.effort ?? '';
  const choose = changes => patch({ models: { ...form.models, [profileKey]: { ...choice, ...changes } } });
  const setModel = next => choose(draftModelChange(launch, model, next));
  const setEffort = effort => choose({ effort });
  const modelOpts = (models?.options ?? []).filter((o) => o.value && o.value !== 'default');
  const curModel = modelOpts.find((o) => o.value === model);
  const baseOpt = curModel ?? (launch === 'agy' && model ? null : modelOpts.find((o) => o.default)) ?? (launch === 'claude' ? modelOpts[0] : null);
  // 本机的模型目录里没写强度时（Claude 常见）也给选：Claude 用通用的五档，Codex 用它常见的四档
  const efforts = pickModel ? effortsFor(launch, baseOpt) : [];
  // 不选时用的强度：Claude 的 settings 里存的 > 模型自己的默认
  const defEffort = (launch === 'claude' ? models?.effort_setting : null) ?? baseOpt?.default_effort ?? null;
  // 模型切换或目录刷新后，预览、首轮和记忆都只用当前模型支持的档位。
  const effort = (launch === 'agy' || (launch === 'codex' && baseOpt)) && !efforts.includes(selectedEffort) ? '' : selectedEffort;
  const effortName = (x) => t(`chat.effort_${x}`, { defaultValue: x });
  const presets = launch === 'agy' ? modelOpts.filter(isOrchestrator) : [];
  const singles = modelOpts.filter(o => !presets.includes(o));
  const modelGroups = groupModelOptions(singles);
  const hasModelGroups = modelGroups.some((g) => g.groupName);
  const modelItem = (o) => {
    const version = o.min_version && t(o.needs_update ? 'chat.model_upgrade' : 'chat.model_min', { version: o.min_version });
    const hint = [version, last?.model === o.value && t('draft.model_last'), o.description].filter(Boolean).join(' · ');
    return {
      label: o.label,
      badge: o.is_group ? t('chat.model_group_badge') : undefined,
      hint: hint || undefined,
      checked: model === o.value,
      keepOpen: effortsFor(launch, o).length > 0,
      onClick: () => setModel(o.value),
    };
  };
  const modelItems = [
    presets.length > 0 && { card: close => (
      <Orchestrators options={presets} selected={model} onPick={value => { setModel(value); close(); }} />
    ) },
    { head: t('chat.model') },
    !modelOpts.length && !loadingModels && { label: t('action.refresh'), onClick: () => refreshModels((n) => n + 1) },
    { label: t('draft.model_default'), checked: !model, keepOpen: effortsFor(launch, modelOpts.find(o => o.default)).length > 0, onClick: () => setModel('') },
    ...(hasModelGroups
      ? modelGroups.flatMap((g) => [g.groupName && { head: g.groupName }, ...g.options.map(modelItem)])
      : singles.map(modelItem)),
    efforts.length > 0 && { card: close => (
      <div className="draft-efforts">
        <div className="chat-pop-h">
          <span>{t('chat.effort_pick')}</span>
          {defEffort && <span>{t('draft.effort_default_is', { name: effortName(defEffort) })}</span>}
        </div>
        <div className="chat-seg" role="radiogroup" aria-label={t('chat.effort_pick')}>
          {['', ...efforts].map(x => (
            <button key={x} type="button" role="radio" aria-checked={effort === x}
              onClick={() => { setEffort(x); close(); }}>
              {x ? effortName(x) : t('draft.effort_default')}
            </button>
          ))}
        </div>
      </div>
    ) },
  ];
  // 按钮上的选择正是上次用的（没另选）：标一下，免得以为默认就是这个
  const usingLast = Boolean(last && !modelTouched && !effortTouched && (model || effort) && (last.model ?? '') === model && (last.effort ?? '') === effort);
  // 按钮上始终是“模型 · 强度”
  const modelLabel = curModel?.label || model || (!modelOpts.length && loadingModels ? t('common.loading') : t('draft.model_default'));
  const effortLabel = effort ? effortName(effort) : defEffort ? effortName(defEffort) : t('draft.effort_default');
  const modelText = efforts.length ? (
    <span className="draft-model-choice">
      <span className="ellipsis">{modelLabel}</span>
      <span> · {effortLabel}</span>
    </span>
  ) : modelLabel;
  const picker = (
    <PopMenu
      sheet
      className="draft-chip draft-model"
      icon={(p) => <Brain {...p} />}
      text={modelText}
      label={usingLast ? t('draft.model_pick_last') : t('chat.model_pick')}
      onOpen={launch === 'claude' ? () => refreshModels((n) => n + 1) : undefined}
      items={modelItems}
    />
  );
  return { picker, model, effort, modelTouched, effortTouched, loadingModels };
}
