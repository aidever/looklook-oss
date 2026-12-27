import { mount, signal, Text, View } from 'nsh';
import { DesktopWindow, protectEditor } from './Desktop';

function Workspace() {
  const changed=signal(false);
  protectEditor(changed,()=>false,()=>'http://127.0.0.1:17321');
  return <View class="flex-1">
    <Text onPress={()=>changed.set(!changed())}>{changed()?'应用到草稿':'编辑文件'}</Text>
  </View>;
}

mount(()=><DesktopWindow render={()=><Workspace/>}/>);
