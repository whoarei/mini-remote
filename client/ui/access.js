'use strict';
async function stopIdle(){
  if(!standbyIdle)return;
  if(hostSession?.pending||hostSession?.peers.size)throw Error('请先结束当前会话');
  closingShare=true;
  await invoke('disconnect');
  await sessionTask?.catch(()=>{});
}
window.hostAccess=(()=>{
  const box=$('#access-policy'),summary=$('#access-summary');
  let next=0;
  async function reload(){
    try {
      const settings=await invoke('access_status');
      if(!settings?.devices)return;
      accessPolicy=settings;
      summary.textContent='长期密码'+(settings.password?'已开启':'已关闭')+' · '+settings.devices.filter(d=>!d.suspended).length+' 台可信设备可用';
    } catch {summary.textContent='无法读取访问设置，长期访问已停用';accessPolicy.enabled=false}
  }
  async function change(change){
    accessBusy=true;
    try{
      await stopIdle();
      accessPolicy=await invoke('access_change',{change});
      await reload();
    }finally{accessBusy=false}
  }
  async function open(){
    if(sharing&&!standbyIdle){info.textContent='请先停止配对或被控会话';return}
    accessBusy=true;
    try{
      await stopIdle();await reload();
      const local=await invoke('local_desktop');
      box.innerHTML=`<h2>远程访问设置</h2>
        <label>本机 IP <select id="policy-ip"></select></label>
        <label><input type="checkbox" id="policy-confirm">每次连接均需在本机确认</label>
        <small id="access-risk">关闭后，持有长期密码或可信凭据的人可直接控制本机。</small>
        <label><input type="checkbox" id="policy-pass">允许长期密码连接</label>
        <div id="pass-tools"><input id="new-password" type="password" autocomplete="new-password" maxlength="256" aria-label="设置长期密码"><button id="random-password">生成密码</button></div>
        <h3>可信设备</h3><div id="grants"></div>
        <p role="alert" id="access-warning"></p>
        <div class="row"><button id="revoke-all">撤销全部访问</button><button id="access-cancel">取消</button><button class="main-action" id="access-save">保存</button></div>`;
      const address=$('#policy-ip'),check=$('#policy-confirm'),use=$('#policy-pass'),secret=$('#new-password');
      address.replaceChildren(...local.addresses.map(a=>new Option(a,a)));
      if(local.addresses.includes(accessPolicy.ip))address.value=accessPolicy.ip;
      check.checked=accessPolicy.confirm;
      check.onchange=()=>$('#access-risk').hidden=check.checked;check.onchange();
      use.checked=accessPolicy.password;
      use.onchange=()=>{secret.value='';secret.type='password';$('#pass-tools').hidden=!use.checked};use.onchange();
      secret.placeholder=accessPolicy.password?'留空保留原密码':'设置 6 至 128 个字符的独立密码';
      $('#random-password').onclick=()=>{
        secret.type='text';
        secret.value=Array.from(crypto.getRandomValues(new Uint8Array(16)),x=>x.toString(16).padStart(2,'0')).join('');
        secret.select();
      };
      async function apply(request,close){
        try{
          await change(request);
          if(close)box.close();else draw();
        }catch(e){$('#access-warning').textContent=String(e)}
      }
      function draw(){
        const grants=$('#grants');
        grants.replaceChildren();
        if(!accessPolicy.devices.length)grants.textContent='暂无绑定。对方申请时可选择「允许并信任」。';
        for(const d of accessPolicy.devices){
          const line=document.createElement('div'),name=document.createElement('span');
          name.textContent=d.name+' · '+d.id.slice(0,8);
          line.append(name);
          for(const [action,label] of [[d.suspended?'resume':'pause',d.suspended?'恢复':'暂停'],['remove','移除']]){
            const b=document.createElement('button');b.textContent=label;
            b.onclick=()=>{if(action!=='remove'||confirm('移除 '+d.name+' 的免码权限？此操作立即生效。'))apply({kind:'device',action,id:d.id},false)};
            line.append(b);
          }
          grants.append(line);
        }
      }
      draw();
      $('#revoke-all').onclick=()=>{if(confirm('清除本机全部被控授权和长期密码？'))apply({kind:'reset'},true)};
      $('#access-cancel').onclick=()=>box.close();
      $('#access-save').onclick=()=>{
        if(!check.checked&&accessPolicy.confirm&&!confirm('关闭确认后，持有长期密码或可信凭据的设备可在桌面解锁时直接控制本机。继续？'))return;
        apply({kind:'save',ip:address.value,confirm:check.checked,enabled:use.checked,password:secret.value},true);
      };
      box.onclose=()=>secret.value='';
      box.showModal();
    }catch(e){info.textContent=String(e)}finally{accessBusy=false}
  }
  $('#access-open').onclick=open;
  async function maintain(){
    if(accessBusy||sharing||connecting||hostPaused||!accessPolicy.enabled||document.querySelector('dialog[open]')||checking||Date.now()<next)return;
    next=Date.now()+4500;
    await localInfo();
    if(sharing||connecting||hostPaused||accessBusy||document.querySelector('dialog[open]'))return;
    addresses.value=accessPolicy.ip;
    if(addresses.value)void beginHost(true);
  }
  reload().then(maintain);
  setInterval(maintain,3000);
  return {open,reload,change};
})();
