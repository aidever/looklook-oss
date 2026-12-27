import { mount, signal, Text, View } from 'nsh';
import { Navigation } from './Navigation';
import { classicPath, emptyCatalog, endpoint, type Catalog } from './model';
import { focusController } from './Focus';

function Fixture() {
  const label=signal('opened');
  const base=emptyCatalog(false);
  const common={device:'demo',born:'2026',launch:'codex',current:false,at:0};
  const model:Catalog={...base,enabled:true,loading:false,canCreate:true,menus:['files','browser','ssh','settings','docs','downloads'],
    rows:[
      {...common,key:'abcde234',title:'更新按钮',phase:'working',project:'站点',attention:false},
      {...common,key:'abcde567',title:'确认发布',phase:'attn',project:'客户端',attention:true},
    ],
    projects:[{key:'p7',device:'demo',name:'站点',docs:true,pinned:true,canCreate:true}],
  };
  const intent=(kind:string,key='',device='',born='')=>label.set([kind,key,device,born].filter(Boolean).join(' '));
  const editor=focusController((kind,data)=>label.set(kind+' '+data.action));
  function simulate() {
    const key='lease';
    editor.receive('source',{key});
    editor.receive('editor',{key,name:'a.js',text:'x',original:'x',editable:true,compare:false});
    editor.dirty.set(true);
    editor.receive('source',{key:'replacement'});
    editor.receive('editor',null);
    label.set(editor.conflict() && editor.editor()?.key===key ? 'draft retained':'lost');
    editor.source('apply','discarded');
  }
  return <View class="flex-1">
    <Text>{label()}</Text>
    <Text onPress={()=>label.set(endpoint('http://127.0.0.1:17321')+classicPath('/s/abcde234?d=other&grant=excluded'))}>route</Text>
    <Text onPress={simulate}>simulate</Text>
    <Navigation model={model} intent={intent} collapse={()=>label.set('closed')} classic={()=>label.set('classic')}
      connect={()=>label.set('connect')} expand={()=>label.set('expanded')} onWeb={false}/>
  </View>;
}
mount(Fixture);
