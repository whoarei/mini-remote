'use strict';

const cliEnabled = $('#cli-enabled');
const fail = (error,message) => ({error,message});
// Capture synchronously, in transition order. The feed never sees credentials,
// clipboard contents, input commands or pixels.
function sessionState() {
  const rows=Array.from(clients.values(),({id,ip,state})=>({id,ip:ip||null,state,last_error:null}));
  const client=rows.length===1 ? rows[0] : {
    state:rows.length?'multiple':'idle',count:rows.length,ip:null,last_error:lastClientError||null
  };
  return {platform:'windows',management:cliEnabled.checked,host:hostSnapshot(),client,clients:rows};
}
const feedInfo=Promise.all([window.__TAURI__.app.getVersion(),deviceName.ready])
  .then(([version])=>({version})).catch(()=>({}));
let publishing=Promise.resolve();
function publishState() {
  const state=sessionState();
  publishing=publishing.then(async()=>invoke('cli_publish',{state:{...await feedInfo,device:deviceName.current,...state}})).catch(()=>{});
}
cliEnabled.onchange=publishState;
async function cliCommand(q) {
  const cmd = q.cmd==='client.route' ? q.operation : q.cmd;
  const targeted = ['client.status','client.displays','client.stats','client.select',
    'client.input','client.text','client.snapshot','client.probe','client.disconnect'].includes(cmd);
  if (q.cmd==='client.route' && (!targeted || typeof q.target!=='string' || !q.target))
    return fail('invalid_args','无效的会话选择');
  const {host,clients:rows,client:summary}=sessionState();
  const matches=q.target ? rows.filter(c=>c.id===q.target || c.ip===q.target) : rows;
  if (targeted && matches.length>1) return {
    ...fail('ambiguous_session','请通过 -s 指定唯一的会话编号'),sessions:matches
  };
  if (targeted && q.target && !matches.length) return fail('not_found','远控会话不存在或已结束');
  const client=matches[0] || summary;
  switch (cmd) {
    case 'status': return {version:await window.__TAURI__.app.getVersion(), platform:'windows',
      device:(await invoke('local_desktop')).name, management:cliEnabled.checked, client:summary, clients:rows, host};
    case 'client.sessions': return rows;
    case 'devices': return (await invoke('list_devices')).map(d => {
      const {ip,name,os,idle,temporary_only,password,trust_paused,saved,offline}=d;
      return {ip,name,os,idle,temporary_only,password,saved,offline,trust_paused,
        chat_reachable:d.chat_reachable,control_reachable:d.control_reachable,
        trusted:canTryTrusted(d) && !trust_paused};
    });
    case 'host.interfaces': return (await invoke('local_desktop')).addresses;
    case 'host.displays':
    case 'host.audio.devices':
    case 'host.capabilities': {
      const [{devices,config}, displays]=await invoke('audio_settings');
      if (cmd==='host.displays') return displays;
      if (cmd==='host.audio.devices') return devices.map(({id,name})=>({id,name}));
      return {displays:displays.length,codecs:['h264'],max_sessions:16,temporary_only:false,
        audio_enabled:config.enabled,audio_devices:devices.length};
    }
    case 'client.status': return client;
    case 'client.stats':
    case 'client.displays':
      return client.state==='connected' ? {worker:true,session:client.id} : fail('not_ready','远控会话未连接');
    case 'doctor': {
      const local=await invoke('local_desktop');
      const diagnostics=await window.runtimeDiagnostics.read().catch(()=>null);
      return {version:await window.__TAURI__.app.getVersion(),platform:'windows',role:q.role||'both',
        management:cliEnabled.checked,addresses:local.addresses,lan:!!local.addresses.length,
        client:client.state,host:host.state,paused:hostPaused,temporary_only:false,
        policy_readable:accessPolicy.readable!==false,diagnostics};
    }
    case 'host.stats':
      return host.peers.map(p=>({id:p.id,stats:hostSession.peers.get(p.id.split('-')[1])?.stats||null}));
    case 'host.access.status': return {
      temporary_only:false, paused:hostPaused, clipboard:clipboardEnabled.checked,
      confirm:false, password:!!accessPolicy.password,
      trusted_devices:accessPolicy.devices.length, trust_enabled:!!accessPolicy.trust_enabled,
      policy_readable:accessPolicy.readable !== false
    };
    case 'host.password.status': return {supported:true,enabled:!!accessPolicy.password};
    case 'host.trust.list': return accessPolicy.devices;
    case 'host.status': return host;
    case 'host.sessions': return host.peers;
    case 'host.requests': return host.requests;
    case 'host.invite.status': return host.invitation;
  }
  const busy = fail('busy','当前会话状态不允许此操作');
  const disabled = fail('disabled','请在设置中开启命令行管理');
  const missing = fail('not_found','目标不存在或已结束');
  if (!cliEnabled.checked) return disabled;
  if (hostSession?.stopPending) return busy;
  if (['client.connect','host.invite'].includes(cmd) && (checking || updateDialog.open || audioDialog.open)) return busy;
  switch (cmd) {
    case 'client.snapshot':
    case 'client.probe':
    case 'client.input':
    case 'client.text':
    case 'client.select':
      if(clients.get(client.id)?.watch && ['client.select','client.input','client.text'].includes(cmd))
        return fail('read_only','仅观看，不能操作对方桌面');
      return client.state==='connected' ? {worker:true,session:client.id} : fail('not_ready','远控会话未连接');
    case 'host.stop':
    case 'host.pause':
    case 'host.resume':
      if (cmd !== 'host.resume') window.devicesPage?.dismissControl();
      if (sharing) {
        if (cmd !== 'host.resume') await stopHost({pause:cmd==='host.pause',temporary:cmd==='host.stop'});
      } else if (cmd === 'host.stop') {
        hostPaused = true;
        window.hostAccess.recovered();
        publishState();
        await localInfo();
      } else {
        await setHostPaused(cmd === 'host.pause');
      }
      break;
    case 'host.trust.suspend':
    case 'host.trust.revoke':
    case 'host.access.settings':
      if(connecting || sharing&&!standbyIdle)return busy;
      if(cmd==='host.access.settings'){await invoke('cli_show');await window.hostAccess.open();}
      else {
        if(!accessPolicy.devices.some(d=>d.id===q.id))return missing;
        await window.hostAccess.change({kind:'device',id:q.id,action:cmd.endsWith('revoke')?'remove':'pause'});
      }
      break;
    case 'client.connect': {
      if(standbyIdle)await stopIdle();
      if (sharing) return busy;
      const {mode,ip,code} = q;
      if (typeof ip !== 'string' || !ip || !modes.includes(mode) ||
          (mode==='code' && !/^[0-9]{8}$/.test(code)) ||
          (mode==='password' && (typeof code!=='string' || !code))) return fail('invalid_args','连接参数无效');
      const duplicate = fail('busy','已有该设备的远控会话，请用 client sessions 查看');
      if (findControl({ip})) return duplicate;
      let id = '',identity;
      if (mode === 'trusted') {
        const matches = (await invoke('list_devices')).filter(d => canTryTrusted(d) && !d.offline && d.ip===ip);
        if (matches.length !== 1) return fail('not_found','找不到唯一的已绑定在线设备');
        id = matches[0].id;identity=matches[0].identity;
      }
      if (!cliEnabled.checked || sharing || checking || updateDialog.open) return busy;
      const session=startClient({mode,ip,identity,code:mode==='trusted' ? '' : code,id,name:''},true);
      if (!session) return duplicate;
      activate($('#out'));
      return {accepted:true,session};
    }
    case 'client.disconnect':
      if (!client.id) return missing;
      await stopClient(clients.get(client.id));
      return {accepted:true,session:client.id};
    case 'client.disconnect_all':
      if (!connecting) return missing;
      await invoke('disconnect');
      break;
    case 'host.invite': {
      if(standbyIdle)await stopIdle();
      if (hostPaused) return busy;
      if (connecting || host.requests.length || host.invitation.active || (sharing && share.hidden)) return busy;
      if (sharing && q.ip && q.ip !== host.ip) return fail('invalid_args','追加邀请必须使用当前地址');
      if (!sharing) {
        await localInfo();
        if (!cliEnabled.checked || connecting || sharing || checking || updateDialog.open) return busy;
        if (!q.ip && addresses.length !== 1) return fail('invalid_args','请用 --ip 指定本机地址');
        if (q.ip && !Array.from(addresses.options).some(o=>o.value===q.ip)) return fail('invalid_args','无此本机地址');
        if (q.ip) addresses.value = q.ip;
      }
      activate($('#in'));
      void share.onclick();
      await invoke('cli_show');
      break;
    }
    case 'host.invite.cancel':
      if (!host.invitation.active) return missing;
      await invoke('cancel_invite');
      break;
    case 'host.review':
    case 'host.reject':
      if (!host.requests.some(r=>r.id===q.id)) return missing;
      if (cmd==='host.reject' && window.devicesPage?.pendingControl?.id===q.id) window.devicesPage.dismissControl();
      else if (cmd==='host.reject') await decide(false);
      else { activate($('#in')); await invoke('cli_show'); }
      break;
    case 'host.disconnect':
      if (!host.peers.some(p=>p.id===q.id)) return missing;
      await invoke('disconnect_peer',{id:Number(q.id.split('-')[1])});
      break;
    case 'host.disconnect_all':
      if (!host.sessions) return missing;
      await stopHost({suspend:true});
      break;
    default: return fail('invalid_args','未知命令');
  }
  return {accepted:true};
}
const cliChannel = new window.__TAURI__.core.Channel();
cliChannel.onmessage = async ({id,request}) => {
  let response;
  try { response = await cliCommand(request); }
  catch { response = fail('failed','操作失败，请检查主窗口'); }
  await invoke('cli_reply',{id,response});
};
invoke('cli_register',{channel:cliChannel}).then(publishState).catch(()=>{
  cliEnabled.checked = false;
  cliEnabled.disabled = true;
});
