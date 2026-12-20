'use strict';
window.hostAccess=(()=>{
  const box=$('#access-policy'),summary=$('#access-summary');
  let next=0, revision=0, failures=0, checkingAddress=false, scrollRequested=false, rendered='';
  const host=$('#host'), note=$('#access-note');
  let loginBusy=false;
  function updateAvailability(){
    const pending=hostSession?.pending||hostSession?.stopPending||hostSession?.stopping;
    box.disabled=!!(accessBusy||connecting||pending);
    note.textContent=connecting?'正在控制其他设备，结束远控后可修改设置。':
      pending?'请先处理当前请求或等待会话结束。':'';
    note.hidden=!note.textContent;
    const generate=$('#random-password');
    if(generate)generate.disabled=sharing&&!standbyIdle;
    const login=$('#linux-login');
    if(login)login.disabled=loginBusy||(sharing&&!standbyIdle);
    updateEye();
  }
  function updateEye(visible){
    const field=$('#new-password'),eye=$('#password-eye');
    if(!field||!eye)return;
    const live=sharing&&!standbyIdle;
    const show=!live&&!!field.value&&(visible??(field.type==='text'));
    field.type=show?'text':'password';
    eye.disabled=live||!field.value;
    const label=show?'隐藏密码':'显示密码';
    eye.title=live?'被控或分享期间不能显示密码':field.value?label:'只能查看本次输入或生成的密码';
    eye.setAttribute('aria-label',label);
    eye.setAttribute('aria-pressed',String(show));
  }
  function clearSecrets(){
    for(const entry of box.querySelectorAll('#linux-login input'))entry.value='';
    const field=$('#new-password');
    if(field){field.value='';updateEye(false);box.oninput?.()}
  }
  function leave(){
    clearSecrets();
    rendered='';
    scrollRequested=false;
    box.replaceChildren();
    box.oninput=box.onchange=null;
  }
  function open(){
    scrollRequested=true;
    selectTab($('#in'));
  }
  // Reserve the local host only for writes. An idle listener must still
  // accept requests while the settings are visible or being edited.
  async function write(action, confirmation=''){
    if(accessBusy||connecting||hostSession?.pending||hostSession?.stopPending||hostSession?.stopping)return false;
    const current=hostSession;
    const disconnect=sharing&&!standbyIdle;
    const prompt=[confirmation,disconnect?'此操作会断开当前被控连接或屏幕分享。':''].filter(Boolean).join('\n');
    if(prompt&&!confirm(prompt+'\n确定继续吗？'))return false;
    accessBusy=true;
    updateAvailability();
    try{
      if(disconnect){
        const task=sessionTask;
        await stopHost();
        await task.catch(()=>{});
      }else if(current)await stopIdle();
      if(sharing||connecting)throw Error('会话状态已变化，请重新确认。');
      await action();
      rendered='';
      await reload(true);
      return true;
    }finally{
      accessBusy=false;
      updateAvailability();
    }
  }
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
  async function reload(force=false){
    if(accessBusy&&!force)return;
    const ticket=++revision;
    try {
      const settings=await invoke('access_status');
      if(ticket!==revision||!settings?.devices)return;
      accessPolicy=settings;
      if(settings.paused)hostPaused=true;
      if(!settings.enabled||hostPaused)recovered();
      const count=settings.trust_enabled ? settings.devices.filter(d=>!d.suspended).length : 0;
      const trusted=settings.devices.filter(d=>d.machine&&!d.suspended&&settings.trust_enabled).length;
      const machinePassword=settings.machine_password==='current';
      const changed=settings.machine_ip&&settings.machine_ip!==settings.ip;
      const serviceSummary=settings.paused?'已暂停':changed?'地址已变，请更新服务配置':
        settings.machine_password==='stale'?'原密码已停用，请更新服务配置':
        [machinePassword?'长期密码':'',trusted?trusted+' 台可信设备':''].filter(Boolean).join(' · ')||'暂无可用授权';
      summary.textContent=settings.service==='ready' ? '无人值守 · '+serviceSummary :
        '长期密码'+(settings.password?'已开启':'已关闭')+' · '+count+' 台可信设备可用';
    } catch {
      if(ticket!==revision)return;
      summary.textContent='无法读取访问设置，长期访问已停用';
      accessPolicy={enabled:false,devices:[],readable:false};
      recovered();
    }
    if(ticket!==revision||host.hidden||document.hidden)return;
    try{
      const local=await invoke('local_desktop');
      if(ticket!==revision||host.hidden||document.hidden)return;
      const key=JSON.stringify([accessPolicy,local.addresses,hostPaused]);
      if(rendered!==key){
        clearSecrets();
        render(local);
        rendered=key;
      }
      updateAvailability();
      if(scrollRequested&&!hostSession?.peers.size&&!hostSession?.pending)
        $('.access-line').scrollIntoView({block:'start'});
      scrollRequested=false;
    }catch{
      if(ticket!==revision)return;
      leave();
      box.textContent='无法读取本机地址，请刷新重试。';
    }
  }
  function change(change,confirmation=''){
    return write(async()=>{
      accessPolicy=await invoke('access_change',{change});
      recovered();
      if(change.kind==='reset')hostPaused=false;
    },confirmation);
  }
  function loginSection(saved){
    const panel=box.querySelector('.machine-access');
    panel.innerHTML=`<div class="row service-heading"><h2>Deepin 登录前远控</h2><small id="login-state">正在检查…</small></div>
    <small>使用独立密码接入同网段的登录界面，登录后断开。此项需管理员授权，撤销桌面访问不会关闭它。</small>
    <fieldset id="linux-login">
      <label class="policy-address">登录前允许连接的网卡<select id="login-interface"></select></label>
      <input id="login-secret" type="password" aria-label="登录前远控密码" placeholder="独立远控密码，至少 12 个字符" maxlength="256" autocomplete="new-password">
      <input id="login-repeat" type="password" aria-label="确认登录前远控密码" placeholder="再次输入，请勿使用系统密码" maxlength="256" autocomplete="new-password">
      <div class="row service-actions"><button id="login-disable">关闭并清除密码</button><button id="login-apply" class="main-action">开启或更换密码</button></div>
    </fieldset><small id="login-result" role="status"></small>`;
    const state=$('#login-state'),result=$('#login-result'),nic=$('#login-interface');
    for(const [ip,name] of saved.interfaces||[])if(!ip.startsWith('169.254.'))nic.add(new Option(name+' · '+ip,name));
    invoke('login_screen_status').then(text=>{state.textContent=text}).catch(()=>{state.textContent='无法读取服务状态'});
    async function configure(enable){
      const secret=enable?$('#login-secret').value:'';
      if(enable&&(!nic.value||[...secret].length<12||[...secret].length>128||!secret.trim())){
        result.textContent='请选择网卡并设置 12 至 128 个字符的独立密码。';return;
      }
      if(enable&&secret!==$('#login-repeat').value){result.textContent='两次输入的密码不一致。';return}
      if(loginBusy||!confirm(enable?'允许持有独立密码的同网段用户控制登录界面？':'关闭登录前远控并删除独立密码？'))return;
      loginBusy=true;accessBusy=true;updateAvailability();
      $('#login-secret').value=$('#login-repeat').value='';
      try{
        await stopIdle();
        result.textContent='请完成系统管理员验证。';
        state.textContent=await invoke('configure_login_screen',{enable,interface:nic.value,secret});
        result.textContent='登录前远控设置已独立保存。';
      }catch(e){result.textContent=String(e)}
      finally{loginBusy=accessBusy=false;updateAvailability();if(!panel.isConnected)void reload()}
    }
    $('#login-apply').onclick=()=>configure(true);
    $('#login-disable').onclick=()=>configure(false);
  }
  function render(local){
    box.innerHTML=`<div class="desktop-access">
      <label class="policy-address">允许连接的地址 <select id="policy-ip"></select></label>
      <label><input type="checkbox" id="policy-pass">允许长期密码连接</label>
      <div id="pass-tools">
        <div class="password-field">
          <input id="new-password" type="password" autocomplete="new-password" spellcheck="false" maxlength="256" aria-label="设置长期密码">
          <button type="button" id="password-eye" aria-controls="new-password">
            <svg viewBox="0 0 24 24" aria-hidden="true">
              <path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12Z"/>
              <circle cx="12" cy="12" r="3"/>
              <path class="eye-slash" d="M3 3l18 18"/>
            </svg>
          </button>
        </div>
        <button id="random-password">生成密码</button>
      </div>
      <label><input type="checkbox" id="policy-trust">允许可信设备免码连接</label>
      <small id="access-risk">验证通过后可直接操作所有屏幕。仅凭 IP 请求控制和新增绑定需要你确认。</small>
      <h3>可信设备</h3><div id="grants"></div>
      <p role="alert" id="access-warning"></p>
      <div class="row access-actions"><button id="revoke-all">撤销桌面访问</button><button id="access-cancel">放弃修改</button><button class="main-action" id="access-save">保存桌面设置</button></div>
    </div>
    <div class="machine-access">
      <div class="row service-heading"><h2>Windows 无人值守</h2><button id="service-pause" hidden>暂停访问</button></div>
      <small id="service-status" role="status">正在检查服务…</small>
      <div id="service-options" hidden>
        <label><input type="checkbox" id="service-password">使用已保存的长期密码</label>
        <small id="service-password-hint"></small>
        <div id="service-grants"></div>
        <button id="service-enroll" hidden>接收新设备绑定申请</button>
      </div>
      <small id="service-risk">所选方式允许控制整台电脑，包括登录、锁屏和切换用户后的桌面。解锁仍需 Windows 验证。</small>
      <div class="row service-actions"><button id="service-manage" disabled>安装服务</button><button id="service-remove" hidden>卸载服务</button></div>
    </div>`;
    const saved=accessPolicy;
    const address=$('#policy-ip'),use=$('#policy-pass'),secret=$('#new-password');
    const trust=$('#policy-trust'), edits=new Map();
    trust.checked=!!accessPolicy.trust_enabled;
    if(saved.readable===false){
      $('#access-warning').textContent='无法读取原配置，请先撤销桌面访问再重新设置。';
      $('#access-save').disabled=true;
    }
    const labels=new Map(saved.interfaces||[]);
    address.replaceChildren(...local.addresses.map(a=>new Option(labels.has(a)?labels.get(a)+' · '+a:a,a)));
    if(local.addresses.includes(accessPolicy.ip))address.value=accessPolicy.ip;
    else if(local.addresses.includes(addresses.value))address.value=addresses.value;
    address.parentElement.hidden=local.addresses.length===1&&address.value===accessPolicy.ip;
    use.checked=accessPolicy.password;
    use.onchange=()=>{secret.value='';updateEye(false);$('#pass-tools').hidden=!use.checked};
    use.onchange();
    secret.oninput=()=>updateEye();
    const eye=$('#password-eye');
    eye.onmousedown=e=>e.preventDefault();
    eye.onclick=()=>updateEye(secret.type==='password');
    secret.placeholder=accessPolicy.password?'留空保留原密码':'设置 6 至 128 个字符的独立密码';
    $('#random-password').onclick=()=>{
      secret.value=Array.from(crypto.getRandomValues(new Uint8Array(16)),x=>x.toString(16).padStart(2,'0')).join('');
      updateEye(true);
      secret.select();
    };
    async function apply(request){
      const invalidates=request.kind==='save'&&saved.machine_password==='current'&&
        (!request.enabled||request.password!=='');
      const warning=$('#access-warning');
      if(request.kind==='save'){
        if(!request.ip){warning.textContent='请选择允许连接的地址。';return}
        if(request.enabled&&(request.password||!saved.password)&&
          (!request.password.trim()||[...request.password].length<6||[...request.password].length>128)){
          warning.textContent='长期密码需要 6 至 128 个字符，不能全为空格。';return;
        }
      }
      const message=request.kind==='reset'?(linuxDesktop?'清除当前用户的可信设备和长期密码。登录前远控将保留独立设置。':
        '清除当前用户的可信设备和长期密码，同时撤销这些设备的无人值守访问。'):
        invalidates?'旧密码将立即停用，相关无人值守连接会断开。新密码需在下方更新服务配置后才能用于无人值守。':
        saved.service==='ready'?'保存设置可能中断受影响的无人值守连接。':'';
      try{
        if(!await change(request,message))return;
        showToast(request.kind==='reset'?'已撤销桌面访问':'桌面设置已保存');
        if(!sharing)void localInfo();
      }catch(e){warning.textContent=String(e)}
    }
    function draw(){
      const grants=$('#grants');
      grants.replaceChildren();
      for(const d of saved.devices){
        const edit=edits.get(d.id);
        if(edit==='remove')continue;
        const suspended=edit ? edit==='pause' : d.suspended;
        const line=document.createElement('div'),name=document.createElement('span');
        name.textContent=d.name+' · '+d.id.slice(0,8)+(d.machine?' · 无人值守':'');
        line.append(name);
        for(const [action,label] of [[suspended?'resume':'pause',suspended?'恢复连接':'暂停'],['remove','移除']]){
          const b=document.createElement('button');b.textContent=label;
          b.onclick=()=>{
            if(action===(d.suspended?'pause':'resume'))edits.delete(d.id);
            else edits.set(d.id,action);
            if(action==='remove'&&use.checked)$('#access-warning').textContent='知道长期密码的人仍能连接，建议同时改密。';
            draw();showService(state);
          };
          line.append(b);
        }
        grants.append(line);
      }
      if(!grants.childElementCount)grants.textContent='暂无绑定。对方申请时可选择「允许并信任」。';
    }
    draw();
    const initialAddress=address.value;
    const edited=()=>edits.size||trust.checked!==!!saved.trust_enabled||use.checked!==!!saved.password||
      secret.value!==''||address.value!==initialAddress;
    const dirty=()=>edited()||!!saved.ip&&address.value!==saved.ip;
    $('#revoke-all').onclick=()=>apply({kind:'reset'});
    $('#access-cancel').onclick=()=>{clearSecrets();render(local);updateAvailability()};
    $('#access-save').onclick=()=>apply({kind:'save',ip:address.value,trust:trust.checked,
      enabled:use.checked,password:secret.value,edits:Array.from(edits,([id,action])=>({id,action}))});
    let state='unknown';
    if(linuxDesktop){
      loginSection(saved);
      box.oninput=box.onchange=()=>showService();
      $('#random-password').addEventListener('click',()=>showService());
      showService();
      return;
    }
    const manage=$('#service-manage'),remove=$('#service-remove'),pause=$('#service-pause');
    const hint=$('#service-status'),options=$('#service-options'),choices=$('#service-grants');
    const machinePassword=$('#service-password'),passwordHint=$('#service-password-hint');
    const enroll=$('#service-enroll');
    const chosen=()=>Array.from(choices.querySelectorAll('input:checked')).map(c=>c.value);
    const canUsePassword=!!saved.password&&!hostPaused;
    machinePassword.checked=canUsePassword&&saved.machine_password==='current';
    for(const d of saved.devices){
      if(!saved.trust_enabled||d.suspended||hostPaused)continue;
      const label=document.createElement('label'),c=document.createElement('input');
      c.type='checkbox';c.value=d.id;c.defaultChecked=!!d.machine;
      label.append(c,document.createTextNode(d.name+' · '+d.id.slice(0,8)));
      choices.append(label);
    }
    const serviceEdited=()=>machinePassword.checked!==(canUsePassword&&saved.machine_password==='current')||
      Array.from(choices.querySelectorAll('input')).some(c=>c.checked!==c.defaultChecked);
    function showService(value){
      if(!secret.isConnected)return;
      $('#access-save').disabled=saved.readable===false||!dirty();
      $('#access-cancel').hidden=!edited()&&(linuxDesktop||!serviceEdited());
      $('#revoke-all').hidden=saved.readable!==false&&!saved.password&&!saved.devices.length;
      if(linuxDesktop)return;
      state=value;
      const install=state==='absent', update=state==='ready'||state==='stopped';
      const available=install||update;
      const validIp=!!saved.ip&&local.addresses.includes(saved.ip);
      manage.textContent=install?'安装服务':'更新服务配置';
      manage.hidden=!available;
      remove.hidden=install||(!update&&state!=='outdated');
      pause.hidden=!update;
      pause.textContent=hostPaused?'恢复访问':'暂停访问';
      options.hidden=!available||hostPaused;
      enroll.hidden=state!=='ready'||!canUsePassword;
      enroll.disabled=!validIp||dirty()||saved.machine_ip!==saved.ip;
      machinePassword.disabled=!canUsePassword;
      const selected=chosen().length||machinePassword.checked;
      manage.disabled=!available||!validIp||hostPaused||!selected||dirty()||saved.readable===false;
      passwordHint.textContent=!saved.password?'请先在上方启用并保存长期密码。':
        saved.machine_password==='stale'?'原密码已失效。勾选后更新服务配置，才能使用新密码。':
        '勾选后，知道密码的人无需绑定即可控制整机。';
      if(!available){
        hint.textContent=state==='outdated'?'服务程序版本不同，请卸载后重新安装。':
          state==='other_user'?'由其他 Windows 账户管理。':'暂时无法读取服务状态。';
      }else if(hostPaused)hint.textContent='已暂停，请先恢复访问。';
      else if(!validIp||dirty())hint.textContent='请先在上方选择访问方式并保存桌面设置，再配置无人值守。';
      else {
        const status=install?'':state==='stopped'?'服务已停止。':'服务运行中。';
        hint.textContent=status+(update&&saved.machine_ip&&saved.machine_ip!==saved.ip?'本机 IP 已改变，请更新服务配置。':
          !selected?'请选择长期密码或至少一台可信设备。':
          '点击「'+manage.textContent+'」并通过管理员验证后生效。');
      }
    }
    box.oninput=()=>showService(state);
    box.onchange=()=>showService(state);
    $('#random-password').addEventListener('click',()=>showService(state));
    showService(saved.service||'unknown');
    invoke('windows_service_status').then(showService,()=>showService('unknown'));
    enroll.onclick=async()=>{
      if(dirty()||sharing||connecting||!confirm('暂时让出无人值守端口，在普通桌面接收绑定申请？仅接受同网段申请，需要你现场批准。等待最多 5 分钟，结束后恢复无人值守。'))return;
      if(!await localInfo()||sharing||connecting||host.hidden||!enroll.isConnected)return;
      addresses.value=saved.ip;
      if(!addresses.value){hint.textContent='本机 IP 已变化，请重新保存。';return}
      activate($('#in'));
      void beginHost(false,null,null,true);
    };
    pause.onclick=async()=>{
      try{await write(()=>setHostPaused(!hostPaused),hostPaused?'':'暂停远程访问并断开当前无人值守连接。')}
      catch(e){hint.textContent=String(e)}
    };
    async function configure(action){
      const deleting=action==='remove',install=action==='install';
      if(!deleting&&(manage.disabled||dirty()))return;
      const devices=deleting?[]:chosen(),password=!deleting&&machinePassword.checked;
      const methods=[password?'长期密码':'',devices.length?devices.length+' 台可信设备':''].filter(Boolean).join('和');
      const message=deleting?'卸载无人值守服务并断开系统连接。普通桌面绑定和密码会保留。':
        '允许通过'+methods+'在登录前、锁屏和切换用户后控制本机（'+saved.ip+'）。'+
        (install?'将安装开机服务，允许专用和域网络的本地子网访问。':'将替换整机授权并重启访问服务，当前无人值守连接会断开。');
      try{
        let result;
        if(await write(async()=>{
          result=await invoke('windows_service_manage',{action,devices,password});
        },message))showToast(result==='ready'?(install?'无人值守服务已启用':'服务配置已更新'):result==='absent'?'已卸载无人值守服务':'请检查 Windows 服务状态');
      }catch(e){hint.textContent=String(e)}
    }
    manage.onclick=()=>configure(state==='absent'?'install':'update');
    remove.onclick=()=>configure('remove');

  }
  $('#settings-access').onclick=open;
  window.__TAURI__.event?.listen('open-access',open);
  window.__TAURI__.event?.listen('access-hidden',leave);
  window.addEventListener('focus',()=>{
    if(!host.hidden&&!document.hidden&&!box.childElementCount)void reload();
  });
  function eligible(){
    return (!linuxDesktop||['OPEN','LOCKED'].includes(desktopState))&&
      !accessBusy&&!sharing&&!connecting&&!hostPaused&&accessPolicy.enabled&&
      !['ready','stopped','outdated','other_user','unknown'].includes(accessPolicy.service)&&
      !document.querySelector('dialog[open]')&&!checking;
  }
  const localAddressPresent=ip=>Array.from(addresses.options).some(o=>o.value===ip);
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
      if(linuxDesktop&&(!accessPolicy.ip||!localAddressPresent(accessPolicy.ip)))await reload();
      if(!available||!localAddressPresent(accessPolicy.ip)){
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
  return {open,reload,leave,clearSecrets,updateAvailability,change,retrySeconds,failed,recovered};
})();
