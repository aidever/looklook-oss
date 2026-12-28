// Decide in the document that owns the router. Under RTC the top document
// has a different history.state; history.length also counts forward entries.
export function backStep(win,path,layer,up) {
  const state=win.history.state;
  if(layer || state?.llLayer>0 || state?.llUp || state?.llDrawer>0 || state?.llSettingsList){
    win.history.back();
    return false;
  }
  if(win.navigation?.canGoBack) {
    win.history.back();
    return false;
  }
  if(path!=='/'){
    up();
    return false;
  }
  return true;
}
