'use strict';
window.hostAccess=(()=>{
  const box=$('#access-policy'),summary=$('#access-summary');
  let next=0, revision=0, failures=0, checkingAddress=false;
  const recovery=$('#host-recovery'), retry=$('#host-retry');
  function retrySeconds(){
    return failures ? Math.max(0, Math.ceil((next-performance.now())/1000)) : 0;
  }
  function recovered(){
    failures=0;next=0;
    recovery.hidden=true;
  }
  function showRetry(){
    const seconds=retrySeconds();
    recovery.querySelector('span').textContent='常驻访问未启动，请检查网卡和端口。'+
      (seconds ? seconds+' 秒后自动重试。' : '等待重试。');
  }
  function failed(){
    if(hostPaused||!accessPolicy.enabled)return;
    const delay=Math.min(30,3*2**Math.min(failures,4));
    failures++;
    next=performance.now()+delay*1000;
    recovery.hidden=false;
    showRetry();
  }
  async function reload(){
    const ticket=++revision;
    try {
      const settings=await invoke('access_status');
      if(ticket!==revision||!settings?.devices)return;
      accessPolicy=settings;
      if(settings.paused)hostPaused=true;
      if(!settings.enabled||hostPaused)recovered();
      const count=settings.trust_enabled ? settings.devices.filter(d=>!d.suspended).length : 0;
      summary.textContent='长期密码'+(settings.password?'已开启':'已关闭')+' · '+count+' 台可信设备可用';
    } catch {
      if(ticket!==revision)return;
      summary.textContent='无法读取访问设置，长期访问已停用';
      accessPolicy={enabled:false,confirm:true,devices:[],readable:false};
      recovered();
    }
  }
  async function change(change){
    accessBusy=true;
    try{
      await stopIdle();
      accessPolicy=await invoke('access_change',{change});
      recovered();
      if(change.kind==='reset')hostPaused=false;
      await reload();
    }finally{accessBusy=false}
  }
  async function open(){
    if(accessBusy||connecting||hostSession?.stopPending)return;
    accessBusy=true;
    try{
      if(sharing&&!standbyIdle){
        if(!confirm('打开远程访问设置将停止配对、屏幕分享和当前被控连接。确定断开并继续吗？'))return;
        const task=sessionTask;
        await stopHost();
        await task.catch(()=>{});
      }else await stopIdle();
      await reload();
      const local=await invoke('local_desktop');
      if(sharing||connecting||document.hidden)return;
      box.innerHTML=`<h2>远程访问设置</h2>
        <label>本机 IP <select id="policy-ip"></select></label>
        <label><input type="checkbox" id="policy-trust">允许可信设备免码连接</label>
        <label><input type="checkbox" id="policy-confirm">每次连接均需在本机确认</label>
        <small id="access-risk">关闭后，持有长期密码或可信凭据的人可直接控制本机。</small>
        <label><input type="checkbox" id="policy-pass">允许长期密码连接</label>
        <div id="pass-tools"><input id="new-password" type="password" autocomplete="new-password" maxlength="256" aria-label="设置长期密码"><button id="random-password">生成密码</button></div>
        <h3>可信设备</h3><div id="grants"></div>
        <div class="row rdp-heading"><strong>登录前远控</strong><button id="rdp-settings">系统远程桌面 ↗</button></div>
        <small id="rdp-status">正在读取系统服务状态…</small>
        <small>通过 Windows 账户登录。系统单独管理，暂停或撤销桌面访问不会关闭此服务。</small>
        <p role="alert" id="access-warning"></p>
        <div class="row"><button id="revoke-all">撤销桌面访问</button><button id="access-cancel">取消</button><button class="main-action" id="access-save">保存</button></div>`;
      const service=$('#rdp-status');
      const readService=async()=>{
        try{service.textContent=await invoke('windows_login_status')||'请检查系统远程桌面设置。'}
        catch{service.textContent='无法读取系统远程桌面状态。'}
      };
      void readService();
      window.addEventListener('focus',readService);
      box.addEventListener('close',()=>window.removeEventListener('focus',readService),{once:true});
      $('#rdp-settings').onclick=async()=>{
        try{await invoke('windows_login_settings')}
        catch(e){service.textContent=String(e)}
      };
      const address=$('#policy-ip'),check=$('#policy-confirm'),use=$('#policy-pass'),secret=$('#new-password');
      const trust=$('#policy-trust'), edits=new Map();
      trust.checked=!!accessPolicy.trust_enabled;
      if(accessPolicy.readable===false){
        $('#access-warning').textContent='无法读取原配置，请先撤销桌面访问再重新设置。';
        $('#access-save').disabled=true;
      }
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
      async function apply(request){
        if(accessBusy)return;
        try{
          await change(request);
          box.close();
          if(!sharing)void localInfo();
        }catch(e){$('#access-warning').textContent=String(e)}
      }
      function draw(){
        const grants=$('#grants');
        grants.replaceChildren();
        for(const d of accessPolicy.devices){
          const edit=edits.get(d.id);
          if(edit==='remove')continue;
          const suspended=edit ? edit==='pause' : d.suspended;
          const line=document.createElement('div'),name=document.createElement('span');
          name.textContent=d.name+' · '+d.id.slice(0,8);
          line.append(name);
          for(const [action,label] of [[suspended?'resume':'pause',suspended?'恢复连接':'暂停'],['remove','移除']]){
            const b=document.createElement('button');b.textContent=label;
            b.onclick=()=>{
              edits.set(d.id,action);
              if(action==='remove'&&use.checked)$('#access-warning').textContent='知道长期密码的人仍能连接，建议同时改密。';
              draw();
            };
            line.append(b);
          }
          grants.append(line);
        }
        if(!grants.childElementCount)grants.textContent='暂无绑定。对方申请时可选择「允许并信任」。';
      }
      draw();
      $('#revoke-all').onclick=()=>{if(confirm('清除当前用户的可信设备和长期密码？Windows 远程桌面需单独关闭。'))apply({kind:'reset'})};
      $('#access-cancel').onclick=()=>box.close();
      $('#access-save').onclick=()=>{
        if(!check.checked&&accessPolicy.confirm&&!confirm('关闭确认后，持有长期密码或可信凭据的设备可在桌面解锁时直接控制本机。继续？'))return;
        apply({kind:'save',ip:address.value,confirm:check.checked,trust:trust.checked,
          enabled:use.checked,password:secret.value,edits:Array.from(edits,([id,action])=>({id,action}))});
      };
      box.onclose=()=>secret.value='';
      box.showModal();
    }catch(e){info.textContent=String(e)}finally{accessBusy=false}
  }
  $('#settings-access').onclick=$('#access-open').onclick=open;
  function eligible(){
    return !accessBusy&&!sharing&&!connecting&&!hostPaused&&accessPolicy.enabled&&
      !document.querySelector('dialog[open]')&&!checking;
  }
  async function maintain(){
    if(failures && !recovery.hidden)showRetry();
    retry.disabled=!!(checkingAddress||!eligible());
    if(checkingAddress||!eligible()||performance.now()<next)return;
    checkingAddress=true;
    retry.disabled=true;
    const ticket=revision;
    try{
      const available=await localInfo();
      if(!eligible()||ticket!==revision)return;
      if(available===undefined)return;
      if(!available||!Array.from(addresses.options).some(o=>o.value===accessPolicy.ip)){
        failed();
        return;
      }
      addresses.value=accessPolicy.ip;
      recovery.hidden=true;
      void beginHost(true);
    }finally{checkingAddress=false;retry.disabled=false}
  }
  retry.onclick=()=>{next=0;void maintain()};
  reload().then(()=>{
    if(hostPaused&&!sharing)void localInfo();
    publishState();
    return maintain();
  });
  setInterval(maintain,1000);
  return {open,reload,change,retrySeconds,failed,recovered};
})();
