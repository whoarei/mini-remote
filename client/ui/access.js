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
      summary.textContent=settings.service==='ready' ?
        '无人值守'+(settings.paused?'已暂停':'服务运行中')+' · '+settings.devices.filter(d=>d.machine&&!d.suspended&&settings.trust_enabled).length+' 台设备已授权':
        '长期密码'+(settings.password?'已开启':'已关闭')+' · '+count+' 台可信设备可用';
    } catch {
      if(ticket!==revision)return;
      summary.textContent='无法读取访问设置，长期访问已停用';
      accessPolicy={enabled:false,devices:[],readable:false};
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
        <small id="access-risk">可信设备和持有有效密码或配对码的人可直接控制本机。仅凭 IP 请求控制或申请绑定时，需你同意。</small>
        <label><input type="checkbox" id="policy-pass">允许长期密码连接</label>
        <div id="pass-tools"><input id="new-password" type="password" autocomplete="new-password" maxlength="256" aria-label="设置长期密码"><button id="random-password">生成密码</button></div>
        <h3>可信设备</h3><div id="grants"></div>
        <div class="row service-heading"><strong>Windows 无人值守</strong><button id="service-manage" disabled>安装服务</button></div>
        <small id="service-status" role="status">正在检查服务…</small>
        <div id="service-grants"></div>
        <small id="service-risk">开机后和退出托盘后仍可连接，能查看登录、锁屏和切换用户后的桌面。解锁需通过 Windows 验证。现场人员也能看到操作。</small>
        <button id="service-pause" hidden>暂停访问</button>
        <p role="alert" id="access-warning"></p>
        <div class="row"><button id="revoke-all">撤销桌面访问</button><button id="access-cancel">取消</button><button class="main-action" id="access-save">保存</button></div>`;
      const address=$('#policy-ip'),use=$('#policy-pass'),secret=$('#new-password');
      const trust=$('#policy-trust'), edits=new Map();
      trust.checked=!!accessPolicy.trust_enabled;
      if(accessPolicy.readable===false){
        $('#access-warning').textContent='无法读取原配置，请先撤销桌面访问再重新设置。';
        $('#access-save').disabled=true;
      }
      address.replaceChildren(...local.addresses.map(a=>new Option(a,a)));
      if(local.addresses.includes(accessPolicy.ip))address.value=accessPolicy.ip;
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
          name.textContent=d.name+' · '+d.id.slice(0,8)+(d.machine?' · 无人值守':'');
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
      const manage=$('#service-manage'),hint=$('#service-status'), choices=$('#service-grants'), pause=$('#service-pause');
      const installed={ready:'运行中。仅接受已授权的可信设备，长期密码仅用于普通模式。',stopped:'服务已停止，请检查 Windows 服务。',outdated:'已安装的服务版本不同。请卸载后重新安装。'};
      let state='unknown', busy=false;
      const chosen=()=>Array.from(choices.querySelectorAll('input:checked')).map(c=>c.value);
      function showService(value){
        if(!manage.isConnected)return;
        state=value;
        const install=state==='absent';
        manage.textContent=install?'安装服务':'卸载服务';
        manage.hidden=!install&&!installed[state];
        manage.disabled=busy||(install&&!chosen().length);
        pause.hidden=state!=='ready';
        pause.textContent=hostPaused?'恢复访问':'暂停访问';
        choices.hidden=!install;
        hint.textContent=install?(choices.childElementCount?'勾选允许访问整台电脑的设备，安装需当前账户确认管理员授权。':'请先保存本机 IP，并至少允许一台可信设备免码连接。'):
          installed[state]||(state==='other_user'?'由其他 Windows 账户管理。':'暂时无法读取服务状态。');
        if(state==='ready')hint.textContent+=(hostPaused?'已暂停。':'')+'更改授权范围需重新安装服务。';
      }
      for(const d of accessPolicy.devices){
        if(!accessPolicy.trust_enabled||d.suspended||hostPaused)continue;
        const label=document.createElement('label'),c=document.createElement('input');
        c.type='checkbox';c.value=d.id;c.onchange=()=>showService(state);
        label.append(c,document.createTextNode(d.name+' · '+d.id.slice(0,8)));
        choices.append(label);
      }
      invoke('windows_service_status').then(showService,()=>showService('unknown'));
      pause.onclick=async()=>{
        if(!hostPaused&&!confirm('暂停远程访问并断开当前无人值守连接？'))return;
        try{await setHostPaused(!hostPaused);box.close()}catch(e){hint.textContent=String(e)}
      };
      manage.onclick=async()=>{
        const install=state==='absent', devices=install?chosen():[];
        if(busy||install&&!devices.length)return;
        if(install&&(edits.size||!trust.checked||use.checked!==!!accessPolicy.password||secret.value||address.value!==accessPolicy.ip)){
          hint.textContent='请先保存上方设置，然后重新打开本页选择设备。';return;
        }
        if(!confirm(install?'允许所选 '+devices.length+' 台设备在登录前、锁屏和切换用户后控制本机？将安装开机服务，并允许专用和域网络的本地子网访问。操作立即生效。':'卸载无人值守服务并断开系统连接？普通桌面绑定会保留。'))return;
        busy=accessBusy=true;
        for(const el of box.querySelectorAll('button,input,select'))el.disabled=true;
        box.oncancel=e=>e.preventDefault();
        try{
          const result=await invoke('windows_service_manage',{install,devices});
          await reload();
          box.close();
          showToast(result==='ready'?'无人值守服务已启用':result==='absent'?'已卸载无人值守服务':'请检查 Windows 服务状态');
        }catch(e){hint.textContent=String(e)}
        finally{
          busy=accessBusy=false;box.oncancel=null;
          for(const el of box.querySelectorAll('button,input,select'))el.disabled=false;
          $('#access-save').disabled=accessPolicy.readable===false;
        }
      };
      $('#revoke-all').onclick=()=>{if(confirm('清除当前用户的可信设备和长期密码，同时撤销这些设备的无人值守访问？'))apply({kind:'reset'})};
      $('#access-cancel').onclick=()=>box.close();
      $('#access-save').onclick=()=>{
        apply({kind:'save',ip:address.value,trust:trust.checked,
          enabled:use.checked,password:secret.value,edits:Array.from(edits,([id,action])=>({id,action}))});
      };
      box.onclose=()=>secret.value='';
      box.showModal();
    }catch(e){info.textContent=String(e)}finally{accessBusy=false}
  }
  $('#settings-access').onclick=$('#access-open').onclick=open;
  function eligible(){
    return !accessBusy&&!sharing&&!connecting&&!hostPaused&&accessPolicy.enabled&&
      !['ready','outdated','other_user'].includes(accessPolicy.service)&&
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
