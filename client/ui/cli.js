'use strict';

const cliEnabled = $('#cli-enabled');
const fail = (error,message) => ({error,message});
// Capture synchronously, in transition order. The feed never sees credentials,
// clipboard contents, input commands or pixels.
function sessionState() {
  const rows=Array.from(clients.values(),({id,ip,state,relay})=>({id,ip:ip||null,state,last_error:null,...(relay?{relay:true}:{})}));
  const client=rows.length===1 ? rows[0] : {
    state:rows.length?'multiple':'idle',count:rows.length,ip:null,last_error:lastClientError||null
  };
  return {platform,management:cliEnabled.checked,host:hostSnapshot(),client,clients:rows};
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
    'client.input','client.text','client.control','client.snapshot','client.probe','client.disconnect'].includes(cmd);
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
    case 'status': return {version:await window.__TAURI__.app.getVersion(), platform,
      device:(await invoke('local_desktop')).name, management:cliEnabled.checked, client:summary, clients:rows, host};
    case 'client.sessions': return rows;
    case 'devices': return deviceGroups(await invoke('list_devices')).map(group => {
      const d=group[0];
      const {ip,name,os,idle,password,trust_paused,saved,offline}=d;
      return {ip,...(group.length>1?{ips:group.map(item=>item.ip)}:{}),name,os,idle,password,saved,offline,trust_paused,
        chat_reachable:d.chat_reachable,control_reachable:d.control_reachable,
        trusted:canTryTrusted(d) && !trust_paused};
    });
    case 'host.interfaces': return (await invoke('local_desktop')).addresses;
    case 'host.displays':
    case 'host.audio.devices':
    case 'host.capabilities': {
      const [{devices,config,codecs}, displays]=await invoke('audio_settings');
      if (cmd==='host.displays') return displays;
      if (cmd==='host.audio.devices') return devices.map(({id,name})=>({id,name}));
      return {displays:displays.length,codecs:codecs||['h264'],max_sessions:16,
        audio_enabled:config.enabled,audio_devices:devices.length};
    }
    case 'client.status': return client;
    case 'client.stats':
    case 'client.displays':
      return client.state==='connected' ? {worker:true,session:client.id} : fail('not_ready','远控会话未连接');
    case 'doctor': {
      const local=await invoke('local_desktop');
      const diagnostics=await window.runtimeDiagnostics.read().catch(()=>null);
      return {version:await window.__TAURI__.app.getVersion(),platform,role:q.role||'both',
        management:cliEnabled.checked,addresses:local.addresses,lan:!!local.addresses.length,
        client:client.state,host:host.state,paused:hostPaused,
        policy_readable:accessPolicy.readable!==false,diagnostics};
    }
    case 'host.stats':
      return host.peers.map(p=>({id:p.id,stats:hostSession.peers.get(p.id.split('-')[1])?.stats||null}));
    case 'host.access.status': return {
       paused:hostPaused, clipboard:await invoke('clipboard_setting'),
      confirm:false, password:!!accessPolicy.password,
      trusted_devices:accessPolicy.devices.length, trust_enabled:!!accessPolicy.trust_enabled,
      policy_readable:accessPolicy.readable !== false
    };
    case 'host.password.status': return {supported:true,enabled:!!accessPolicy.password};
    case 'host.trust.list': return accessPolicy.devices;
    case 'host.status': {
      if(!hostSession?.standby)return host;
      const current=await invoke('access_status');
      if(!current?.listen_ips)return host;
      const ips=window.hostAccess.listeningIps(current);
      return {...host,ip:ips[0]||null,ips};
    }
    case 'host.sessions': return host.peers;
    case 'host.requests': return host.requests;
  }
  const busy = fail('busy','当前会话状态不允许此操作');
  const disabled = fail('disabled','请在设置中开启命令行管理');
  const missing = fail('not_found','目标不存在或已结束');
  if (!cliEnabled.checked) return disabled;
  if (hostSession?.stopPending && cmd.startsWith('host.')) return busy;
  if (cmd==='client.connect' && (checking || updateDialog.open || audioDialog.open)) return busy;
  switch (cmd) {
    case 'client.snapshot':
    case 'client.probe':
    case 'client.input':
    case 'client.control':
    case 'client.text':
    case 'client.select':
      if(clients.get(client.id)?.watch && ['client.select','client.input','client.text','client.control'].includes(cmd))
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
    case 'host.access.settings':
      await invoke('cli_show');
      window.hostAccess.open();
      break;
    case 'host.trust.suspend':
    case 'host.trust.revoke':
      if(accessBusy||sharing&&!standbyIdle||window.hostAccess.localOnly())return busy;
      if(!accessPolicy.devices.some(d=>d.id===q.id))return missing;
      if(!await window.hostAccess.change({kind:'device',id:q.id,action:cmd.endsWith('revoke')?'remove':'pause'}))return busy;
      break;
    case 'client.connect': {
      if (controlBlocked()) return busy;
      const {mode,ip,secret} = q;
      if (typeof ip !== 'string' || !ip || !modes.includes(mode) ||
          (mode==='password' && (typeof secret!=='string' || !secret))) return fail('invalid_args','连接参数无效');
      const duplicate = fail('busy','已有该设备的远控会话，请用 client sessions 查看');
      if (controlsHere({ip})) return fail('busy',mutualControlMessage);
      if (findControl({ip})) return duplicate;
      let id = '',identity,expected;
      if (mode === 'trusted') {
        const matches = (await invoke('list_devices',{trustedIp:ip})).filter(d => canTryTrusted(d) && !d.offline && d.ip===ip);
        if (matches.length !== 1) return fail('not_found','找不到唯一的已绑定在线设备');
        ({id,identity,expected}=matches[0]);
      }
      // Discovery may finish after a controller has joined or left.
      if (!cliEnabled.checked || checking || updateDialog.open || audioDialog.open ||
          controlBlocked() || findControl({ip})) return busy;
      if (controlsHere({ip})) return fail('busy',mutualControlMessage);
      const session=startClient({mode,ip,identity,expected,secret:mode==='trusted' ? '' : secret,id,name:''},true);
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
      await invoke('disconnect',{scope:'viewers'});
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
