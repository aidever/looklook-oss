import { useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';

export default function SentTranslation({ trInput, displayMode }) {
  const { t } = useTranslation();
  const [showSent, setShowSent] = useState(displayMode === 'bilingual');
  useEffect(() => setShowSent(displayMode === 'bilingual'), [displayMode]);
  return (
    <div className="tr-user-sent">
      <button
        type="button"
        className="tr-user-sent-btn"
        aria-expanded={showSent}
        onClick={() => setShowSent((v) => !v)}
      >
        {showSent
          ? t('translator.hide_sent', { lang: (trInput.dst_lang || 'EN').toUpperCase() })
          : t('translator.sent_as', { lang: (trInput.dst_lang || 'EN').toUpperCase() })}
      </button>
      {showSent && <div className="tr-user-sent-body">{trInput.sent_text}</div>}
    </div>
  );
}
