import { useTranslation } from 'react-i18next';

export function isOrchestrator(option) {
  return /^gemini-pro-orchestrator(?:-|$)/.test(option?.value);
}

export function Orchestrators({ options, selected, disabled, onPick }) {
  const { t } = useTranslation();
  return (
    <div className="model-orchestration">
      <strong>{t('chat.orchestrate')}</strong>
      <small>{t('chat.orchestrate_hint')}</small>
      <div className="chat-seg">
        {options.map(o => (
          <button type="button" key={o.value} role="menuitemradio" aria-checked={selected === o.value}
            disabled={disabled} onClick={() => onPick(o.value)}>
            {o.label || o.value}
          </button>
        ))}
      </div>
    </div>
  );
}
