import { GlobalContextMenu } from '../src-ui/shared/GlobalContextMenu.jsx';
// 仅通过 Vite 开发服务器访问 /scripts/controls.html，不加入发行包。
import { useState } from 'react';
import { createRoot } from 'react-dom/client';
import { Button, ConfirmProvider, Field, Modal, Switch, useConfirm } from '../src-ui/shared/ui.jsx';
import Select from '../src-ui/shared/Select.jsx';
import SentTranslation from '../src-ui/shared/SentTranslation.jsx';
import { showManualCopy } from '../src-ui/shared/chatCopy.js';
import '../src-ui/styles.css';

function Gallery() {
  const [value, setValue] = useState('');
  const [result, setResult] = useState('');
  const [open, setOpen] = useState(false);
  const [checked, setChecked] = useState(false);
  const confirm = useConfirm();
  const picker = (
    <Select aria-label="浏览器" name="browser" value={value} onChange={e => setValue(e.target.value)} required>
      <option value="" disabled>请选择浏览器</option>
      <optgroup label="内置">
        <option value="a">工作空间</option>
        <option value="b" disabled>离线</option>
      </optgroup>
      <optgroup label="个人">
        <option value="c">个人浏览器</option>
        <option value="d">{'long-name-'.repeat(9)}</option>
      </optgroup>
    </Select>
  );
  return (
    <section style={{ maxWidth: 600, margin: 'auto', padding: 16, display: 'grid', gap: 16 }}>
      <h1>控件验收</h1>
      <div className="chat-user" data-mid="">
        <div className="chat-bubble">显示翻译内容
          <SentTranslation trInput={{ dst_lang: 'en', sent_text: 'Show translation' }} />
        </div>
      </div>
      <form onSubmit={e => {
        e.preventDefault();
        setResult(new FormData(e.currentTarget).get('browser'));
      }}>
        <Field label="浏览器">{picker}</Field>
        <Button type="submit">提交</Button> <output>{result}</output>
      </form>
      <Select disabled aria-label="不可用" value="1" options={[[1, '不可用']]} />
      <Switch checked={checked} onChange={setChecked} label="启用" />
      <Field label="名称"><input placeholder="请输入名称" /></Field>
      <Button disabled>禁用按钮</Button>
      <Button onClick={() => setOpen(true)}>弹窗内选择</Button>
      <Button onClick={() => showManualCopy('第一行\n第二行')}>手动复制</Button>
      <Button onClick={async () => setResult(await confirm({ title: '填写意见', input: {} }) || '取消')}>填写意见</Button>
      <Modal open={open} title="选择" onClose={() => setOpen(false)}>{picker}</Modal>
    </section>
  );
}
createRoot(document.getElementById('controls')).render(<ConfirmProvider><GlobalContextMenu /><Gallery /></ConfirmProvider>);
