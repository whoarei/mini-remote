'use strict';
window.userStore = (() => {
  const call = (op, fields={}) => window.__TAURI__.core.invoke('storage', {request:{op,...fields}});
  const previous = {};
  try {
    for (const [k,v] of Object.entries(localStorage))
      if (/^(theme|accent|mainTab|mainZoom|collapseOffline|updateCheck|adaptiveBitrate|alias:[a-f0-9]{64})$/.test(k)) previous[k]=v;
  } catch {}
  const touched = new Set();
  const ready = call('web',{data:previous}).then(data=>{
    for (const [k,v] of Object.entries(data||{})) if (!touched.has(k)) {
      if(v==='')localStorage.removeItem(k);
      else localStorage.setItem(k,v);
    }
    window.dispatchEvent(new Event('preferences-ready'));
  }).catch(()=>{});
  let pending=ready;
  function save(key,value) {
    touched.add(key);
    try {
      if(value===null)localStorage.removeItem(key);
      else localStorage.setItem(key,value);
    } catch {}
    pending=pending.then(()=>call('web_save',{data:{[key]:value??''}})).catch(()=>{});
  }
  return {call,ready,save};
})();
