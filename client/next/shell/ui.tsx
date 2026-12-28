import { colorScheme, Image, Text, View, windowSize, type JSX } from 'nsh';
import { icons } from './generated/icons';
import logo from './generated/icon.png';

const light = {
  base:'#ffffff', side:'#f5f8f7', inset:'#edf2ef', line:'#e0e7e3', ink:'#1b2924',
  text:'#374740', hint:'#617169', brand:'#087457', active:'#dcefe7', primary:'#087657',
  warn:'#a15606', warnBg:'#fff1d9', danger:'#ba3b38', blue:'#2563c4', dot:'#99aaa2',
};
const dark = {
  base:'#141a18', side:'#19211e', inset:'#242f2a', line:'#35423c', ink:'#f2f7f5',
  text:'#d2dfda', hint:'#a0b2a9', brand:'#67d9b0', active:'#173e31', primary:'#0a7556',
  warn:'#ffc672', warnBg:'#42321b', danger:'#ff928e', blue:'#94bdff', dot:'#667b72',
};
export const theme = () => colorScheme() === 'dark' ? dark : light;
export const compact = () => windowSize().width < 880;
export type Glyph = keyof typeof icons;
export const Logo = () => <Image src={logo} style={{width:30,height:30}} />;
export function Icon(p: { icon: Glyph; size?: number; color?: string }) {
  return <Image src={icons[p.icon]} style={{width:p.size ?? 17,height:p.size ?? 17,tintColor:p.color ?? theme().text}}/>;
}

export function Caption(p:{children:JSX.Element; strong?:boolean; color?:string; size?:number; grow?:boolean}) {
  return <Text style={{fontSize:p.size ?? 13, fontWeight:p.strong ? '600':'400', color:p.color ?? theme().text, numberOfLines:1,
    flexShrink:1,flexGrow:p.grow ? 1:0}}>{p.children}</Text>;
}

export function Action(p:{
  name:string; icon?:Glyph; run:()=>void; selected?:boolean; disabled?:boolean;
  iconOnly?:boolean; primary?:boolean; grow?:boolean; count?:number; small?:boolean; warning?:boolean;
}) {
  const fg = () => p.disabled ? theme().hint : p.primary ? '#ffffff' : p.warning ? theme().warn : p.selected ? theme().brand : theme().text;
  return <View role="button" accessibilityLabel={p.name} disabled={!!p.disabled} onPress={()=>{if (!p.disabled) p.run()}}
    style={{flexDirection:'row', alignItems:'center', justifyContent:p.iconOnly || p.primary ? 'center':'flex-start',
      height:compact() ? 44 : p.small ? 32:38, gap:8, paddingHorizontal:p.iconOnly?0:10, borderRadius:9,
      width:p.iconOnly ? (compact()?44:34):undefined,flexGrow:p.grow?1:0, flexShrink:p.iconOnly?0:1, opacity:p.disabled ? 0.6:1,
      backgroundColor:p.primary?theme().primary:p.selected?theme().active:'transparent'}}
    hoverStyle={{backgroundColor:p.primary?'#075d47':theme().inset}}
    focusVisibleStyle={{borderWidth:2,borderColor:theme().brand}}
    activeStyle={{opacity:.65}}>
    {p.icon ? <Icon icon={p.icon} color={fg()}/> : null}
    {!p.iconOnly ? <Caption strong={p.primary || p.selected} color={fg()}>{p.name}</Caption>:null}
    {!!p.count && !p.iconOnly ? <Caption size={12} color={theme().brand} strong>{String(p.count)}</Caption>:null}
  </View>;
}

export const pageLabels: Record<string, [string,string]> = {
  home:['会话','Sessions'], assistant:['助理','Assistant'], tasks:['任务','Tasks'], workbenches:['工作台','Workbenches'],
  history:['历史','History'], files:['文件','Files'], browser:['浏览器','Browser'], ssh:['SSH 主机','SSH hosts'],
  system:['系统','System'], settings:['设置','Settings'], ai:['AI 工具','AI tools'], devices:['电脑','Computers'],
  account:['账号','Account'], membership:['会员','Membership'], members:['成员','Members'], space:['团队空间','Team space'],
  docs:['文档','Documents'], report:['帮助与反馈','Help & feedback'], project:['项目','Project'], new:['新会话','New chat'],
  plugin:['插件','Plugin'], session:['会话','Session'], downloads:['下载','Downloads'],
};
export const titleOf = (key:string,en:boolean) => pageLabels[key]?.[en ? 1:0] || 'Looklook Next';

const states: Record<string,[string,string]> = {
  attn:['等你处理','Needs you'], working:['进行中','Working'], background:['后台运行','Background'],
  error:['启动失败','Launch failed'], done:['已完成','Done'], failed:['执行失败','Failed'],
  paused:['已暂停','Paused'], stopped:['已停止','Stopped'], idle:['空闲','Idle'], offline:['离线','Offline'], cached:['缓存','Cached'],
};
export const stateText = (phase:string,en:boolean) => states[phase]?.[en?1:0] || '';
export const stateColor = (phase:string) =>
  phase === 'attn' ? theme().warn : ['error','failed'].includes(phase) ? theme().danger :
  ['working','background'].includes(phase) ? theme().brand : phase === 'done' ? theme().blue : theme().hint;
