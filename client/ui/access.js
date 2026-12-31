'use strict';
window.hostAccess=(()=>{
  const box=$('#access-policy'),summary=$('#access-summary');
  let next=0, revision=0, failures=0, checkingAddress=false, scrollRequested=false, rendered='';
  const host=$('#host'), note=$('#access-note');
  const sameNetwork=(a,b)=>a?.mode===b?.mode&&
    JSON.stringify([...(a?.ids||[])].sort())===JSON.stringify([...(b?.ids||[])].sort());
  const needsNetworkUpdate=s=>s.machine_listen && !sameNetwork(s.listen,s.machine_listen);
  const candidates=s=>s.listen_ips||[s.ip].filter(Boolean);
  const listeningIps=s=>candidates(s).filter(ip=>!s.bound_ips||s.bound_ips.includes(ip));
  let controller=false, editId, starting=false, timer, generation=0;
  const guarded=()=>controller||!!(hostSession&&!hostSession.watch&&hostSession.peers.size);
  const protectedArgs=()=>editId===undefined?{}:{editId};
  const active=()=>controller||sharing&&!standbyIdle;
  function updateAvailability(){
    const pending=hostSession?.pending||hostSession?.stopPending||hostSession?.stopping;
    const editing=editId!==undefined,locked=guarded()&&!editing;
    box.disabled=!!(accessBusy||pending||starting||locked);
    $('#access-local').hidden=!locked&&!editing&&!starting;
    $('#local-edit').hidden=editing;
    $('#local-edit').disabled=!!(starting||pending||accessBusy);
    $('#local-finish').hidden=!editing;
    $('#local-finish').disabled=accessBusy;
    note.textContent=pending?'请先处理当前请求或等待会话结束。':
      starting?'正在暂停远程输入…':
      editing?'远端仍能看到画面，键鼠和文本输入已暂停。保存、离开或约两分钟后恢复。':
      locked?'仅本机可修改访问设置。修改期间会暂停远程输入，连接保持。':'';
    note.hidden=!note.textContent;
    const generate=$('#random-password');
    if(generate)generate.disabled=active();
    for(const b of box.querySelectorAll('#copy-relay,#qr-relay'))b.disabled=active();
    if(active()&&$('#relay-qr')?.open)$('#relay-qr').close();
    updateEye();
  }
  async function checkController(){
    const remote=await invoke('remote_input_active').catch(()=>true);
    if(controller===!!remote)return;
    controller=!!remote;
    if(controller&&editId===undefined)clearSecrets();
    updateAvailability();
  }
  function finishEdit(){
    generation++;
    starting=false;
    clearTimeout(timer);
    if(editId===undefined)return;
    const id=editId;
    editId=undefined;
    void invoke('end_local_edit',{id}).catch(()=>{});
    rendered='';
    clearSecrets();
    updateAvailability();
  }
  $('#local-finish').onclick=()=>{finishEdit();void reload()};
  $('#local-edit').onclick=async()=>{
    if(starting||accessBusy||!guarded())return;
    const ticket=++generation;
    starting=true;
    updateAvailability();
    try{
      const id=await invoke('begin_local_edit');
      if(!Number.isSafeInteger(id))throw Error('无法确认远程输入已暂停');
      if(ticket!==generation||host.hidden||document.hidden){
        await invoke('end_local_edit',{id});return;
      }
      editId=id;
      // Always start with a clean form after remote input has stopped.
      clearSecrets();
      box.replaceChildren();
      rendered='';
      timer=setTimeout(()=>{finishEdit();void reload()},115000);
      await reload();
    }catch(e){showToast(String(e))}
    finally{if(ticket===generation){starting=false;updateAvailability()}}
  };
  setInterval(()=>{if(!host.hidden&&!document.hidden)void checkController()},500);
  function updateEye(visible){
    const field=$('#new-password'),eye=$('#password-eye');
    if(!field||!eye)return;
    const live=active();
    const show=!live&&!!field.value&&(visible??(field.type==='text'));
    field.type=show?'text':'password';
    eye.disabled=live||!field.value;
    const label=show?'隐藏密码':'显示密码';
    eye.title=live?'被控或分享期间不能显示密码':field.value?label:'只能查看本次输入或生成的密码';
    eye.setAttribute('aria-label',label);
    eye.setAttribute('aria-pressed',String(show));
  }
  function clearSecrets(){
    const relay=$('#relay-registration');
    if(relay){relay.value='';relay.oninput?.()}
    const field=$('#new-password');
    if(field){field.value='';updateEye(false);box.oninput?.()}
  }
  function leave(){
    finishEdit();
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
  // Only disruptive writes stop the inbound worker. Outbound viewers
  // never use these credentials.
  async function write(action, confirmation='',restart=true){
    if(accessBusy||starting||(guarded()&&editId===undefined)||
      hostSession?.pending||hostSession?.stopPending||hostSession?.stopping)return false;
    const current=hostSession;
    const disconnect=restart&&sharing&&!standbyIdle;
    const prompt=[confirmation,disconnect?'此操作会断开当前被控连接或屏幕分享。':''].filter(Boolean).join('\n');
    if(prompt&&!confirm(prompt+'\n确定继续吗？'))return false;
    accessBusy=true;
    updateAvailability();
    try{
      const id=editId;
      if(disconnect){
        const task=sessionTask;
        await stopHost({forSettings:true,editId:id});
        await task.catch(()=>{});
      }else if(restart&&current)await stopIdle();
      if(id!==editId||restart&&sharing)throw Error('会话状态已变化，请重新确认。');
      await action();
      finishEdit();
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
    const hint = accessPolicy.session_protocol===2 && accessPolicy.service==='ready'
      ? '当前为 RDP 会话，返回本机桌面后会重新登记。'
      : '常驻访问未启动，请检查网卡和端口。';
    recovery.querySelector('span').textContent=hint+
      (seconds ? seconds+' 秒后自动重试。' : '等待重试。');
  }
  function failed(reason=''){
    if(reason.includes('解锁')||reason.includes('桌面状态')||reason.includes('服务暂不可用')){recovered();return}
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
      await checkController();
      const settings=await invoke('access_status');
      if(ticket!==revision||!settings?.devices)return;
      accessPolicy=settings;
      if(settings.paused)hostPaused=true;
      if(!settings.enabled||hostPaused)recovered();
      const count=settings.trust_enabled ? settings.devices.filter(d=>!d.suspended).length : 0;
      const trusted=settings.devices.filter(d=>d.machine&&!d.suspended&&settings.trust_enabled).length;
      const machinePassword=settings.machine_password==='current';
      const changed=needsNetworkUpdate(settings);
      const serviceSummary=settings.paused?'已暂停':changed?'网卡选择已变，请更新服务配置':
        settings.machine_password==='stale'?'原密码已停用，请更新服务配置':
        [machinePassword?'长期密码':'',trusted?trusted+' 台可信设备':''].filter(Boolean).join(' · ')||'仅桌面访问';
      summary.textContent=settings.service==='ready' ? '后台授权 · '+serviceSummary :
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
  function change(change,confirmation='',disconnect=false){
    const restart=disconnect||change.kind==='reset'||!!(hostSession?.standby&&change.listen&&
      !sameNetwork(change.listen,accessPolicy.listen||{mode:'all'}));
    return write(async()=>{
      accessPolicy=await invoke('access_change',{change,...protectedArgs()});
      recovered();
      if(change.kind==='reset')hostPaused=false;
    },confirmation,restart);
  }
  // This panel is independent of long-term access and the service's install
  // state. Never send a URL to the launcher or change access policy here.
  function driverPanel(){
    const panel=$('#virtual-driver');
    if(!panel)return;
    const status=$('#driver-state'),source=$('#driver-source'),guide=$('#driver-guide');
    const check=$('#driver-check'),open=$('#driver-open'),copy=$('#driver-copy'),info=$('#driver-info');
    let url='';
    async function detect(){
      if(check.disabled)return;
      status.textContent='检测中…';
      check.disabled=true;
      try{
        const result=await invoke('virtual_driver_status');
        if(!panel.isConnected)return;
        url=result.page;
        status.textContent=result.ready?'已就绪':'未检测到';
        status.dataset.ready=String(result.ready);
        source.hidden=result.ready&&info.hidden;
        copy.disabled=!url;
        $('#driver-caption').textContent=result.ready?'驱动已启用，远控时最多可创建 3 块虚拟屏。':'安装后，远控时最多可创建 3 块虚拟屏。';
      }catch{
        status.textContent='检测失败';
        status.dataset.ready='false';
        source.hidden=false;
      }finally{check.disabled=false}
    }
    check.onclick=detect;
    copy.onclick=()=>copyText(url,'驱动下载链接');
    open.onclick=async()=>{
      open.disabled=true;
      try{await invoke('open_virtual_driver')}
      catch(e){showToast(String(e))}
      finally{open.disabled=false}
    };
    guide.onclick=()=>{
      info.hidden=!info.hidden;
      guide.setAttribute('aria-expanded',String(!info.hidden));
      source.hidden=info.hidden&&status.dataset.ready==='true';
    };
    void detect();
  }
  function render(local){
    const prelogin=!linuxDesktop||accessPolicy.greeter!==false;
    box.innerHTML=`<div class="desktop-access">
      <div class="network-policy" role="group" aria-labelledby="network-heading">
        <h3 id="network-heading">监听网卡</h3>
        <div class="network-modes">
          <label><input type="radio" name="listen-mode" id="listen-all">所有网卡</label>
          <label><input type="radio" name="listen-mode" id="listen-selected">指定网卡</label>
        </div>
        <div id="listen-adapters"></div>
        <small id="listen-hint" role="status"></small>
      </div>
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
      <label id="disconnect-option" hidden><input type="checkbox" id="disconnect-existing">同时断开当前所有被控连接</label>
      <p role="alert" id="access-warning"></p>
      <div class="row access-actions"><button id="revoke-all">撤销桌面访问</button><button id="access-cancel">放弃修改</button><button class="main-action" id="access-save">保存桌面设置</button></div>
    </div>
    <div class="machine-access">
      <div class="row service-heading"><h2>远控服务</h2><button id="service-pause" hidden>暂停访问</button></div>
      <small id="service-status" role="status">正在检查服务…</small>
      <div id="service-options" hidden>
        <h3>${prelogin?'登录前、锁屏及退出托盘后':'登录后锁屏及退出托盘后'}允许的访问方式</h3>
        <label><input type="checkbox" id="service-password">允许使用已保存的长期密码</label>
        <small id="service-password-hint"></small>
        <div id="service-grants"></div>
        <label><input type="checkbox" id="service-restrict">限制远控连接来源</label>
        <small>开启后只允许同网段和已保存的直连地址。更改直连列表后需更新服务配置。关闭时，任何能连接本机的 IPv4 地址都可发起认证。</small>
        <div id="relay-settings">
          <label><input type="checkbox" id="service-relay" aria-controls="relay-config">允许通过自建中继连接</label>
          <small id="relay-rules"></small>
          <div id="relay-config" hidden>
            <input type="password" id="relay-registration" autocomplete="off" spellcheck="false" maxlength="100" aria-label="被控端中继注册码">
            <small>注册码仅供本机使用。安装或更新服务后，复制连接码给控制端。对方仍需长期密码或已有可信绑定。</small>
            <div class="row" id="relay-tools" hidden>
              <button type="button" id="copy-relay">复制中继连接码</button>
              <button type="button" id="qr-relay">手机扫码</button>
              <button type="button" id="check-relay">检查中继</button>
            </div>
            <small id="relay-status" role="status"></small>
          </div>
        </div>
      </div>
      <small id="service-risk">${prelogin?'请仅为可信人员勾选登录前、锁屏及后台访问方式。每人都能操作同一桌面，登录或解锁仍需系统验证。':'本机只支持已登录的 X11 桌面。登录前和注销后无法连接，解锁仍需系统验证。'}</small>
      <div class="row service-actions"><button id="service-manage" disabled>安装服务</button><button id="service-remove" hidden>卸载服务</button></div>
      ${linuxDesktop?'':`<section id="virtual-driver" aria-labelledby="driver-heading">
        <div class="row"><h3 id="driver-heading">虚拟显示驱动</h3><span role="status" id="driver-state">检测中…</span></div>
        <small id="driver-caption">安装后，远控时最多可创建 3 块虚拟屏。</small>
        <div id="driver-source" class="row" hidden>
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 2 3 7v10l9 5 9-5V7ZM3 7l9 5 9-5m-9 5v10M7.5 4.5l9 5"/></svg>
          <div><strong>virtual-display-rs</strong><small>GitHub 最新发布版 · Windows x64</small></div>
          <button type="button" class="main-action" id="driver-open">打开下载页 <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M13 4h7v7M20 4 9 15M9 4H4v16h16v-5"/></svg></button>
          <button type="button" id="driver-copy" title="复制下载链接" aria-label="复制下载链接" disabled><svg viewBox="0 0 24 24" aria-hidden="true"><rect x="8" y="8" width="13" height="13" rx="2"/><path d="M15 5V3H3v12h2"/></svg></button>
        </div>
        <div class="row driver-tools">
          <button type="button" id="driver-guide" aria-controls="driver-info" aria-expanded="false"><svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9"/><path d="M9 9a3 3 0 1 1 5 2.3q-2 1-2 2.7m0 2.8h.01"/></svg>安装说明</button>
          <button type="button" id="driver-check"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 4v6h-6M4 20v-6h6M20 10a8 8 0 0 0-15-2m-1 6a8 8 0 0 0 15 2"/></svg>重新检测</button>
        </div>
        <ol id="driver-info" hidden>
          <li>点「打开下载页」，在 GitHub 最新发布页选择 Windows x64 安装包。</li>
          <li>请本机管理员核对驱动来源及证书要求，确认可信后再安装。</li>
          <li>安装后点「重新检测」。若仍未检测到，请确认驱动已启用，且被控端和远控服务已更新。</li>
        </ol>
      </section>`}
    </div>`;
    driverPanel();
    const saved=accessPolicy;
    const use=$('#policy-pass'),secret=$('#new-password');
    const trust=$('#policy-trust'), edits=new Map();
    trust.checked=!!accessPolicy.trust_enabled;
    if(saved.readable===false){
      $('#access-warning').textContent='无法读取原配置，请先撤销桌面访问再重新设置。';
      $('#access-save').disabled=true;
    }
    const all=$('#listen-all'), some=$('#listen-selected'), adapters=$('#listen-adapters');
    const initial=saved.listen||{mode:'all'};
    const rows=new Map((saved.adapters||[]).map(a=>[a.id,a]));
    for(const id of initial.ids||[]){
      if(!rows.has(id))rows.set(id,{id,name:id,addresses:[]});
    }
    all.checked=initial.mode==='all';
    some.checked=!all.checked;
    for(const {id,name,addresses:ips} of rows.values()){
      const label=document.createElement('label'), c=document.createElement('input');
      c.type='checkbox';c.value=id;c.checked=!!initial.ids?.includes(id);
      const title=document.createElement('span'), detail=document.createElement('small');
      title.textContent=name;detail.textContent=ips.join(' · ')||'未连接';
      label.append(c,title,detail);adapters.append(label);
    }
    const network=()=>all.checked?{mode:'all'}:{mode:'selected',
      ids:Array.from(adapters.querySelectorAll('input:checked'),c=>c.value).sort()};
    const networkEdited=()=>initial.mode==='pending'?all.checked||network().ids.length>0:!sameNetwork(initial,network());
    const invalidNetwork=()=>!all.checked&&!network().ids.length;
    function showNetwork(){
      adapters.hidden=all.checked;
      $('#listen-hint').textContent=all.checked?'自动监听所有可用的 IPv4 网卡，包括新增网卡和虚拟网卡。':
        initial.mode==='pending'&&!networkEdited()?'旧 IP 无法对应到唯一网卡。请重新选择，原有密码和设备授权已保留。':
        !rows.size?'未找到可用网卡，请连接网络后刷新。':
        invalidNetwork()?'请至少选择一张网卡。':
        '可多选。地址变化后自动跟随，断开的网卡恢复后会重新监听。';
    }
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
        if(invalidNetwork()){warning.textContent='请至少选择一张网卡。';return}
        if(request.enabled&&(request.password||!saved.password)&&
          (!request.password.trim()||[...request.password].length<6||[...request.password].length>128)){
          warning.textContent='长期密码需要 6 至 128 个字符，不能全为空格。';return;
        }
      }
      const message=request.kind==='reset'?'清除当前用户的可信设备和长期密码，同时撤销已授权的登录前和锁屏访问。':
        invalidates?'旧密码将立即停用，相关无人值守连接会断开。新密码需在下方更新服务配置后才能用于无人值守。':
        saved.trust_enabled&&!request.trust?'关闭免码访问会断开通过可信设备授权建立的连接。':
        request.edits.some(e=>e.action==='pause'||e.action==='remove')?'通过所选设备授权建立的连接会断开。':
        saved.service==='ready'&&networkEdited()?'切换网卡后需更新服务配置，完成前长期访问将暂停。':
        saved.service==='ready'?'新连接将使用保存后的设置。已失效的后台授权不能继续使用。':'';
      try{
        const disconnect=!$('#disconnect-option').hidden&&$('#disconnect-existing').checked;
        if(!await change(request,message,disconnect))return;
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
        name.textContent=d.name+' · '+d.id.slice(0,8)+(d.machine?' · 后台授权':'');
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
    const edited=()=>edits.size||trust.checked!==!!saved.trust_enabled||use.checked!==!!saved.password||
      secret.value!==''||networkEdited();
    const dirty=()=>edited();
    $('#revoke-all').onclick=()=>apply({kind:'reset'});
    $('#access-cancel').onclick=()=>{finishEdit();clearSecrets();render(local);updateAvailability()};
    $('#access-save').onclick=()=>apply({kind:'save',listen:network(),trust:trust.checked,
      enabled:use.checked,password:secret.value,edits:Array.from(edits,([id,action])=>({id,action}))});
    let state='unknown';
    const manage=$('#service-manage'),remove=$('#service-remove'),pause=$('#service-pause');
    const hint=$('#service-status'),options=$('#service-options'),choices=$('#service-grants');
    const machinePassword=$('#service-password'),passwordHint=$('#service-password-hint');
    const restrict=$('#service-restrict');
    restrict.checked=!!saved.restricted;
    const relay=$('#service-relay'),registration=$('#relay-registration');
    const relayStatus=$('#relay-status'),checkRelay=$('#check-relay');
    relay.checked=!!saved.relay;
    registration.placeholder=saved.relay?'已配置 '+saved.relay+'，留空保留':'粘贴被控端注册码';
    let relayAddress=saved.relay, relayRevision=0;
    const relayEdited=()=>relay.checked!==!!saved.relay||(relay.checked&&!!registration.value.trim());
    relay.onchange=()=>{if(!relay.checked)registration.value='';registration.oninput()};
    registration.oninput=async()=>{
      const revision=++relayRevision, code=registration.value.trim();
      delete relayStatus.dataset.online;
      relayStatus.textContent='';
      relayAddress=code?null:saved.relay;
      if(!code)return;
      try{
        const address=await invoke('inspect_registration',{code});
        if(revision!==relayRevision)return;
        relayAddress=address;
        relayStatus.textContent='将连接 '+address+'。请确认这是可信的中继地址。';
      }catch(e){
        if(revision!==relayRevision)return;
        relayStatus.dataset.online='false';
        relayStatus.textContent=String(e);
      }
      showService(state);
    };
    $('#copy-relay').onclick=async()=>{
      if(active()||relayEdited())return;
      try{
        const code=await invoke('relay_invitation',{qr:false});
        if(!active()&&registration.isConnected&&!relayEdited())await copyText(code,'中继连接码');
      }catch(e){relayStatus.textContent=String(e)}
    };
    $('#qr-relay').onclick=async()=>{
      if(active()||relayEdited())return;
      try{
        const png=await invoke('relay_invitation',{qr:true});
        if(active()||!registration.isConnected||relayEdited())return;
        const dialog=$('#relay-qr'), image=dialog.querySelector('img');
        const url=URL.createObjectURL(window.chatTransfers.png(png));
        image.src=url;
        dialog.onclose=()=>{URL.revokeObjectURL(url);image.removeAttribute('src')};
        dialog.showModal();
      }catch(e){relayStatus.textContent=String(e)}
    };
    checkRelay.onclick=async()=>{
      checkRelay.disabled=true;
      relayStatus.textContent='正在检查中继…';
      delete relayStatus.dataset.online;
      try{
        const online=await invoke('relay_status');
        relayStatus.dataset.online=String(online);
        relayStatus.textContent=online?'中继已连接，等待远控认证。':'中继可达，本机未登记。请检查访问授权和出口网卡。';
      }catch(e){relayStatus.dataset.online='false';relayStatus.textContent=String(e)}
      finally{checkRelay.disabled=false}
    };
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
    const serviceEdited=()=>relayEdited()||restrict.checked!==!!saved.restricted||machinePassword.checked!==(canUsePassword&&saved.machine_password==='current')||
      Array.from(choices.querySelectorAll('input')).some(c=>c.checked!==c.defaultChecked);
    function showService(value){
      if(!secret.isConnected)return;
      $('#disconnect-option').hidden=!hostSession?.peers.size||hostSession.watch||!saved.password||use.checked&&!secret.value;
      showNetwork();
      $('#access-save').disabled=saved.readable===false||invalidNetwork()||!dirty();
      $('#access-cancel').hidden=!edited()&&!serviceEdited();
      $('#revoke-all').hidden=saved.readable!==false&&!saved.password&&!saved.devices.length;
      state=value;
      const install=state==='absent'||state==='residual', update=state==='ready'||state==='stopped'||state==='legacy';
      const available=install||update;
      const validIp=candidates(saved).some(ip=>local.addresses.includes(ip));
      manage.textContent=install?'安装服务':'更新服务配置';
      manage.hidden=!available;
      remove.hidden=!update&&state!=='outdated'&&state!=='incomplete';
      remove.textContent=state==='incomplete'?'清理剩余服务':'卸载服务';
      pause.hidden=!update;
      pause.textContent=hostPaused?'恢复访问':'暂停访问';
      options.hidden=!available||hostPaused;
      machinePassword.disabled=!canUsePassword;
      relay.disabled=restrict.checked;
      restrict.disabled=relay.checked;
      $('#relay-config').hidden=!relay.checked;
      $('#relay-tools').hidden=!saved.relay||relayEdited()||state!=='ready';
      $('#relay-rules').textContent=restrict.checked?'中继无法核对控制端来源 IP。启用中继前需取消上方的来源限制。':
        relay.checked?'经中继连接时，本机显示中继地址。启用期间无法按控制端 IP 限制来源。':'两端无法直连或网络不支持双向 UDP 时，可通过中继远控。';
      const selected=chosen().length||machinePassword.checked;
      manage.disabled=saved.x11===false||!available||!validIp||hostPaused||(!saved.password&&!saved.devices.some(d=>saved.trust_enabled&&!d.suspended))||dirty()||saved.readable===false||
        (relay.checked&&(restrict.checked||!relayAddress));
      passwordHint.textContent=!saved.password?'请先在上方启用并保存长期密码。':
        saved.machine_password==='stale'?'原密码已失效。勾选后更新服务配置，才能使用新密码。':
        '勾选后，知道密码的人无需绑定即可控制整机。';
      if(saved.x11===false)hint.textContent='被控和屏幕分享需要本机登录 X11 桌面。请在登录时选择 Xorg 会话。';
      else if(!available){
        const missingIp=saved.machine_ip&&local.addresses.length&&!local.addresses.includes(saved.machine_ip);
        hint.textContent=state==='incomplete'?'远控服务安装不完整。请用原管理账户清理剩余服务，再点「安装服务」。':
          state==='outdated'?'服务与当前程序版本不同。'+
          (missingIp?'服务保存的 IP 已不可用，请先恢复原网卡或组网连接。':'')+
          '可在「设置 → 软件更新」中一并升级，无需先卸载服务。升级前请保留备用连接。':
          state==='other_user'?'由其他系统账户管理。':'暂时无法读取服务状态。';
      }else if(state==='legacy')hint.textContent='检测到旧版登录前服务。更新配置将替换旧独立密码。';
      else if(hostPaused)hint.textContent='已暂停，请先恢复访问。';
      else if(dirty()||invalidNetwork())hint.textContent='请先保存上方的网卡和桌面访问设置。';
      else if(!validIp)hint.textContent='正在等待所选网卡连接网络。';
      else {
        const status=state==='residual'?'发现旧目录，安装服务时会检查并隔离残留文件。':
          install?'长期访问需要安装服务。':state==='stopped'?'服务已停止。':'服务运行中。';
        hint.textContent=status+(update&&needsNetworkUpdate(saved)?'监听网卡已改变，请更新服务配置。':
          state==='ready'&&listeningIps(saved).length<candidates(saved).length?'部分地址未能监听，请检查 TCP 47321 端口占用。':
          !selected?'仅在桌面解锁且托盘运行时接受长期访问。':
          '点击「'+manage.textContent+'」并通过管理员验证后生效。');
      }
    }
    box.oninput=()=>showService(state);
    box.onchange=()=>showService(state);
    $('#random-password').addEventListener('click',()=>showService(state));
    showService(saved.service||'unknown');
    invoke('remote_service_status').then(showService,()=>showService('unknown'));
    pause.onclick=async()=>{
      try{await write(()=>setHostPaused(!hostPaused,protectedArgs()),hostPaused?'':'暂停远程访问并断开当前无人值守连接。')}
      catch(e){hint.textContent=String(e)}
    };
    async function configure(action){
      const deleting=action==='remove',install=action==='install';
      if(!deleting&&(manage.disabled||dirty()))return;
      const devices=deleting?[]:chosen(),password=!deleting&&machinePassword.checked;
      const relayChange=!deleting&&relayEdited()?{relay:relay.checked?registration.value.trim():''}:{};
      const methods=[password?'长期密码':'',devices.length?devices.length+' 台可信设备':''].filter(Boolean).join('和');
      const message=deleting?(state==='incomplete'?'清理剩余的远控服务。桌面绑定和密码会保留，清理后需重新安装服务。':
        '卸载远控服务并停止长期访问。桌面绑定和密码会保留。'):
        (state==='residual'?'将检查旧目录，安装成功后清理旧版服务文件。':'')+
        (methods?'允许通过'+methods+(prelogin?'在登录前、锁屏和退出托盘后控制本机。':'在已登录的 X11 桌面锁屏或退出托盘后控制本机。'):'仅在桌面解锁且托盘运行时接受长期访问。')+
        (initial.mode==='all'?'将监听所有 IPv4 网卡，包括新接入的网络。':'监听网卡为 '+initial.ids.map(id=>rows.get(id)?.name||id).join('、')+'。')+
        (install?'将安装开机服务。':'将替换整机授权并重启访问服务，已有连接会断开。')+
        (relay.checked?'本机会主动连接自建中继 '+relayAddress+'，持有连接码的设备可发起远控认证。':saved.relay?'将停止通过中继接入。':'')+
        (linuxDesktop?'':'防火墙规则适用于域、专用和公用网络。')+
        (restrict.checked?'仅允许本地子网和本次保存的直连地址。':'允许所有可达的 IPv4 地址发起认证，包括公网地址。');
      try{
        let result;
        if(await write(async()=>{
          result=await invoke('remote_service_manage',{action,devices,password,restricted:restrict.checked,...relayChange,...protectedArgs()});
        },message))showToast(result==='ready'?(install?'远控服务已启用':'服务配置已更新'):result==='absent'?'已卸载远控服务':'请检查服务状态');
      }catch(e){
        // The helper may already have removed a registration before a cleanup error.
        if(!linuxDesktop)showService(await invoke('remote_service_status').catch(()=>state));
        hint.textContent=String(e);
      }
    }
    manage.onclick=()=>configure(state==='absent'||state==='residual'?'install':'update');
    remove.onclick=()=>configure('remove');

  }
  $('#settings-access').onclick=open;
  window.__TAURI__.event?.listen('open-access',open);
  window.__TAURI__.event?.listen('access-hidden',leave);
  window.addEventListener('focus',()=>{
    if(!host.hidden&&!document.hidden&&!box.childElementCount)void reload();
  });
  function canMaintain(){
    return (!linuxDesktop||(accessPolicy.x11!==false&&['OPEN','LOCKED'].includes(desktopState)))&&
      !accessBusy&&!sharing&&!watching()&&!hostPaused&&accessPolicy.enabled&&
      !document.querySelector('dialog[open]')&&!checking;
  }
  const eligible=()=>canMaintain()&&accessPolicy.service==='ready'&&!needsNetworkUpdate(accessPolicy);
  let nextServiceCheck=0;
  const localAddressPresent=ip=>Array.from(addresses.options).some(o=>o.value===ip);
  async function maintain(){
    if(failures && !recovery.hidden)showRetry();
    retry.disabled=!!(checkingAddress||!eligible());
    if(checkingAddress||!canMaintain()||performance.now()<next)return;
    checkingAddress=true;
    retry.disabled=true;
    try{
      // A worker may exit while SCM is restarting the two Windows services.
      // Its final reload then caches "stopped" even after the broker is back.
      if(!eligible()){
        if(linuxDesktop||!['stopped','unknown'].includes(accessPolicy.service)||
           performance.now()<nextServiceCheck)return;
        nextServiceCheck=performance.now()+3000;
        const before=revision;
        const state=await invoke('remote_service_status').catch(()=>null);
        if(state!=='ready'||before!==revision||!canMaintain())return;
        await reload();
        if(!eligible())return;
      }
      const ticket=revision;
      const available=await localInfo();
      if(!eligible()||ticket!==revision)return;
      if(available===undefined)return;
      if(!listeningIps(accessPolicy).some(localAddressPresent))await reload();
      if(!eligible())return;
      const ip=listeningIps(accessPolicy).find(localAddressPresent);
      if(!available||!ip){
        recovered();
        return;
      }
      addresses.value=ip;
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
  // Keep copyable IPs current without discarding a password or unsaved edits.
  let refreshing=false;
  setInterval(async()=>{
    if(refreshing||accessBusy||host.hidden||document.hidden||!accessPolicy.adapters||
       (sharing&&!hostSession?.standby))return;
    refreshing=true;
    try{
      const snapshot=await invoke('access_status');
      if(JSON.stringify(snapshot.adapters)===JSON.stringify(accessPolicy.adapters)&&
        JSON.stringify(snapshot.bound_ips)===JSON.stringify(accessPolicy.bound_ips))return;
      if(!$('#access-cancel')?.hidden||accessBusy||host.hidden)return;
      await reload();
      if(hostSession?.standby)hostSession.ip=listeningIps(accessPolicy)[0]||null;
      await localInfo();
      publishState();
    }catch{/* A temporary enumeration failure must not clear edits. */}
    finally{refreshing=false}
  },3000);
  return {localOnly:()=>guarded()||starting||editId!==undefined,open,reload,leave,clearSecrets,updateAvailability,change,retrySeconds,failed,recovered,listeningIps};
})();
