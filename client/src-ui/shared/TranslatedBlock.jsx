import { quoteBlock } from './quoteAlignment.js';
import { alignMarkdown } from './translationView.js';
import { useEffect, useState } from 'react';
import { useTranslation as useT } from 'react-i18next';
import { Languages, RefreshCw, AlertTriangle } from 'lucide-react';
import { matchingTranslation, translationKey, shortLangTag, useTranslator } from './translator.js';

/**
 * 通用翻译块包装器：
 * - 自动在需要时请求该块译文（支持 lazy 模式，如 Thinking 仅在展开后触发）
 * - 显示清晰的“已译 · EN→ZH”标识，并支持单块一键切换 译文 / 双语 / 原文
 * - 移动端 (375px) 与桌面端均采用清晰上下堆叠双语对照，避免左右分栏挤压
 */
export function TranslatedBlock({
  itemKey: rawKey,
  field = 'text',
  blockType = null,
  text,
  domain = 'Claude assistant output',
  lazy = false,
  renderContent,
  compact = false,
}) {
  const { t } = useT();
  const tr = useTranslator();
  const [localMode, setLocalMode] = useState(null); // null = follow session mode

  // 全局显示模式切换时重置单块覆盖，保证顶部全局开关始终一致生效
  useEffect(() => {
    setLocalMode(null);
  }, [tr?.displayMode]);

  const enabled = Boolean(tr?.enabled && (!blockType || tr.blockEnabled?.(blockType) !== false));
  const itemKey = translationKey(rawKey, text);
  const cached = enabled ? matchingTranslation(tr.blocks, itemKey, field, text) : null;
  const fid = `${itemKey}::${field}`;
  const isPending = enabled && tr.pendingKeys?.has(fid);
  const err = enabled ? tr.failedKeys?.[fid] : null;

  const requestBlock = tr?.requestBlock;
  useEffect(() => {
    if (enabled && !lazy && text && itemKey && requestBlock) {
      requestBlock(itemKey, field, text, domain);
    }
  }, [enabled, lazy, itemKey, field, text, domain, requestBlock]);

  if (!enabled) {
    return renderContent(text, false);
  }

  const mode = localMode || tr.displayMode || 'translated';
  const hasTranslation = Boolean(cached?.text);
  const srcTag = shortLangTag(cached?.src_lang || tr.state?.pinned_lang || tr.state?.current_egress_lang, 'EN');
  const dstTag = shortLangTag(cached?.dst_lang || tr.state?.user_lang, 'ZH');

  const cycleLocal = () => {
    setLocalMode((prev) => {
      const cur = prev || tr.displayMode || 'translated';
      return cur === 'translated' ? 'bilingual' : cur === 'bilingual' ? 'original' : 'translated';
    });
  };

  const badge = (
    <div className={`tr-block-bar ${compact ? 'tr-block-bar-compact' : ''}`}>
      {isPending ? (
        <span className="tr-chip tr-chip-loading" aria-live="polite">
          <Languages size={12} aria-hidden="true" />
          {t('translator.translating')}
        </span>
      ) : hasTranslation ? (
        <>
          <span className="tr-chip" title={t('translator.translated_hint')}>
            <Languages size={12} aria-hidden="true" />
            {t('translator.badge_pair', { src: srcTag, dst: dstTag })}
          </span>
          <div className="tr-mode-pills" role="group" aria-label={t('translator.display_mode')}>
            <button
              type="button"
              className={`tr-pill ${mode === 'translated' ? 'active' : ''}`}
              aria-pressed={mode === 'translated'}
              onClick={() => setLocalMode('translated')}
            >
              {t('translator.mode_translated')}
            </button>
            <button
              type="button"
              className={`tr-pill ${mode === 'bilingual' ? 'active' : ''}`}
              aria-pressed={mode === 'bilingual'}
              onClick={() => setLocalMode('bilingual')}
            >
              {t('translator.mode_bilingual')}
            </button>
            <button
              type="button"
              className={`tr-pill ${mode === 'original' ? 'active' : ''}`}
              aria-pressed={mode === 'original'}
              onClick={() => setLocalMode('original')}
            >
              {t('translator.mode_original')}
            </button>
          </div>
          <button
            type="button"
            className="tr-pill-mobile"
            aria-label={t('translator.display_mode')}
            onClick={cycleLocal}
          >
            {mode === 'translated'
              ? t('translator.mode_translated')
              : mode === 'bilingual'
                ? t('translator.mode_bilingual')
                : t('translator.mode_original')}
          </button>
        </>
      ) : err ? (
        <button
          type="button"
          className="tr-chip tr-chip-err"
          onClick={() => tr.requestBlock(itemKey, field, text, domain, true)}
          title={err}
        >
          <RefreshCw size={12} aria-hidden="true" />
          {t('translator.retry_block')}
        </button>
      ) : lazy ? (
        <button
          type="button"
          className="tr-chip tr-chip-action"
          onClick={() => tr.requestBlock(itemKey, field, text, domain, true)}
        >
          <Languages size={12} aria-hidden="true" />
          {t('translator.translate_now')}
        </button>
      ) : null}
    </div>
  );

  if (!hasTranslation || mode === 'original') {
    return (
      <div className="tr-wrap" data-quote-block="" ref={quoteBlock(text)}>
        {(hasTranslation || isPending || err || lazy) && badge}
        {renderContent(text, false)}
      </div>
    );
  }

  if (mode === 'bilingual') {
    return (
      <div className="tr-wrap">
        {badge}
        {alignMarkdown(text, cached.text).map(({ source, translation }, index) => (
          <div className="tr-pair" key={index}>
            {translation && <div className="tr-primary" data-quote-block="" ref={quoteBlock(source || translation, translation)}>{renderContent(translation, true)}</div>}
            {source && <div className="tr-original-box">
              <div className="tr-original-body" data-quote-block="" ref={quoteBlock(source)}>{renderContent(source, false)}</div>
            </div>}
          </div>
        ))}
      </div>
    );
  }

  return (
    <div className="tr-wrap">
      {badge}
      <div className="tr-primary" data-quote-block="" ref={quoteBlock(text, cached.text)}>{renderContent(cached.text, true)}</div>
    </div>
  );
}

/**
 * 会话内翻译官状态条（显示在 Composer 上方或会话头部）：
 * - 显示当前出口目标语言（如 ZH ↔ JA）与一键切换显示模式（译/双/原）
 * - 出口 IP 漂移时给出非破坏性提醒：[保持原语言] / [切换为新语言]
 * - 命中 CN/HK/TW/MO 或 IPv6 泄漏时给出柔和提示
 */
export function TranslatorSessionBanner({ children }) {
  const { t } = useT();
  const tr = useTranslator();
  if (!tr?.enabled || !tr.state) return children;

  const { state, displayMode, cycleDisplayMode, switchSessionLang, dismissedDrift, dismissDrift } = tr;
  const activeLang = shortLangTag(state.pinned_lang || state.current_egress_lang, 'EN');
  const userLang = shortLangTag(state.user_lang, 'ZH');
  const driftLang = state.drift_suggested_lang && state.drift_suggested_lang !== dismissedDrift ? state.drift_suggested_lang : null;

  return (
    <div className="tr-session-banner">
      <div className="tr-session-row">
        <span className="tr-session-tag">
          <Languages size={13} aria-hidden="true" />
          <span>{t('translator.active_bar', { user: userLang, target: activeLang })}</span>
          {state.current_country && <span className="tr-country-pill">{state.current_country}</span>}
        </span>
        <div className="tr-session-actions">
          <button
            type="button"
            className="tr-mode-cycle"
            onClick={cycleDisplayMode}
            aria-label={t('translator.display_mode')}
            title={t('translator.display_mode')}
          >
            {displayMode === 'translated'
              ? t('translator.mode_translated')
              : displayMode === 'bilingual'
                ? t('translator.mode_bilingual')
                : t('translator.mode_original')}
          </button>
          {children}
        </div>
      </div>
      {driftLang && (
        <div className="tr-alert-row" role="status">
          <AlertTriangle size={13} aria-hidden="true" />
          <span className="grow">
            {t('translator.drift_notice', {
              country: state.current_country || '?',
              prev: activeLang,
              next: shortLangTag(driftLang, 'EN'),
            })}
          </span>
          <button
            type="button"
            className="btn btn-plain btn-sm"
            onClick={() => dismissDrift?.(driftLang)}
          >
            {t('translator.drift_keep', { lang: activeLang })}
          </button>
          <button
            type="button"
            className="btn btn-secondary btn-sm"
            onClick={() => switchSessionLang(driftLang)}
          >
            {t('translator.drift_switch', { lang: shortLangTag(driftLang, 'EN') })}
          </button>
        </div>
      )}
      {state.region_warning && (
        <div className="tr-alert-row tr-alert-warn" role="alert">
          <AlertTriangle size={13} aria-hidden="true" />
          <span>{t('translator.region_warning', { country: state.current_country || '' })}</span>
        </div>
      )}
      {state.v6_leak && (
        <div className="tr-alert-row tr-alert-warn" role="alert">
          <AlertTriangle size={13} aria-hidden="true" />
          <span>{t('translator.v6_leak_warning')}</span>
        </div>
      )}
    </div>
  );
}

/**
 * 翻译失败拦截恢复条（fail-closed）：绝不静默发中文，由用户显式选择重试或直接发原文
 */
export function TranslatorFailBar({ error, onRetry, onSendOriginal, onDismiss }) {
  const { t } = useT();
  if (!error) return null;
  return (
    <div className="tr-fail-bar" role="alert">
      <div className="tr-fail-msg">
        <AlertTriangle size={14} aria-hidden="true" />
        <span>{t('translator.send_blocked', { detail: error })}</span>
      </div>
      <div className="tr-fail-acts">
        <button type="button" className="btn btn-primary btn-sm" onClick={onRetry}>
          {t('translator.retry_send')}
        </button>
        <button type="button" className="btn btn-secondary btn-sm" onClick={onSendOriginal}>
          {t('translator.send_original_anyway')}
        </button>
        <button type="button" className="btn btn-plain btn-sm" onClick={onDismiss}>
          {t('action.cancel')}
        </button>
      </div>
    </div>
  );
}
