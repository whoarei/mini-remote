(() => {
  'use strict';
  const one = selector => document.querySelector(selector);
  const all = selector => [...document.querySelectorAll(selector)];
  const search = one('#search'), results = one('#matches'), list = one('#matches div');
  one('#tools').hidden = false;
  function selectPlatform(value) {
    for (const b of all('[data-pick]')) b.setAttribute('aria-pressed',b.dataset.pick === value);
    for (const element of all('main [data-os]')) {
      element.hidden = value !== 'all' && value !== element.dataset.os;
    }
    find();
  }
  for (const b of all('[data-pick]')) b.onclick = () => selectPlatform(b.dataset.pick);

  // Give results stable destinations even inside long sections and tables.
  const entries = all('section :is(h2,h3,h4,p,li,tr,pre,figcaption)')
    .filter(el => !el.matches('li:has(p),li:has(ul),li:has(ol)'))
    .map((el,i) => {
      el.id ||= 'item-'+i;
      return {el, title:el.closest('section').querySelector('h2').textContent};
    });
  const highlights = [];
  function clearMarks(){
    for(const mark of highlights.splice(0)) {
      const parent=mark.parentNode;
      mark.replaceWith(document.createTextNode(mark.textContent));
      parent.normalize();
    }
  }
  function highlight(el, term) {
    const walker = document.createTreeWalker(el,NodeFilter.SHOW_TEXT);
    const nodes=[];
    while(walker.nextNode()) nodes.push(walker.currentNode);
    for (const node of nodes) {
      const value=node.data.toLowerCase();
      let remaining=node, start=0, index;
      while ((index=value.indexOf(term,start))>=0) {
        const hit=remaining.splitText(index-start);
        remaining=hit.splitText(term.length);
        const mark=document.createElement('mark');
        hit.replaceWith(mark);
        mark.append(hit);
        highlights.push(mark);
        start=index+term.length;
      }
    }
  }
  function find(){
    clearMarks();
    list.replaceChildren();
    const term = search.value.trim().toLowerCase();
    results.hidden=!term;
    if(!term) return;
    for(const {el,title} of entries) {
      if(el.closest('[hidden]')) continue;
      const text = el.textContent.trim().replace(/\s+/g,' ');
      const index = text.toLowerCase().indexOf(term);
      if(index<0) continue;
      highlight(el,term);
      const a = document.createElement('a');
      a.href='#'+el.id;
      a.textContent=title;
      const label=document.createElement('span');
      label.textContent=(index>15?'…':'')+text.slice(Math.max(0,index-15),index+term.length+24)+(index+term.length+24<text.length?'…':'');
      highlight(label,term);
      a.append(label);
      list.append(a);
    }
    one('#matches strong').textContent=list.childElementCount ? list.childElementCount+' 处匹配' : '未找到，请缩短关键词或选择全部平台';
  }
  search.addEventListener('input',find);
  search.addEventListener('focus',()=>{if(search.value.trim()) results.hidden=false});
  search.addEventListener('keydown',e=>{
    if(e.isComposing) return;
    if(e.key==='Enter') list.firstElementChild?.click();
    if(e.key==='ArrowDown' && list.firstElementChild) {
      e.preventDefault(); list.firstElementChild.focus();
    }
  });
  document.addEventListener('keydown', e=>{
    if(e.key==='Escape' && !one('dialog').open) {
      results.hidden=true;
      search.value=''; find();
    }
  });
  document.addEventListener('click', e=>{
    if(!e.target.closest('#tools') || e.target.closest('a')) results.hidden=true;
    const link=e.target.closest('a[href^="#"]');
    if(!link) return;
    const target=document.getElementById(link.hash.substring(1));
    if(target?.closest('[hidden]')) {selectPlatform('all'); results.hidden=true}
    if (target && link.closest('#matches')) {
      requestAnimationFrame(()=>target.scrollIntoView({block:'center'}));
    }
  });
  const dialog=one('#zoom-dialog');
  for (const shot of all('main .shot')) {
    shot.tabIndex=0;
    shot.setAttribute('role','button');
    shot.setAttribute('aria-label','放大图片 · '+shot.querySelector('img').alt);
    shot.onclick=()=>{
      const copy=shot.parentElement.cloneNode(true);
      for(const node of copy.querySelectorAll('[id],[role],[tabindex]')) {
        for(const key of ['id','role','tabindex','aria-label']) node.removeAttribute(key);
      }
      dialog.querySelector('div').replaceChildren(copy);
      dialog.showModal();
      dialog.scrollTop=0;
    };
    shot.onkeydown=e=>{if(e.key==='Enter'||e.key===' '){e.preventDefault();shot.click()}};
  }
  dialog.onclick=()=>dialog.close();
  dialog.onclose=()=>dialog.querySelector('div').replaceChildren();
  for (const pre of all('pre')) {
    const box=document.createElement('div'), head=document.createElement('div');
    box.className='codebox'; head.className='codehead';
    const code=pre.querySelector('code');
    head.textContent=code.className.replace('language-','') || '命令';
    const button=document.createElement('button');
    button.textContent='复制';
    button.onclick=async()=>{
      try{
        await navigator.clipboard.writeText(code.textContent.trimEnd());
        button.textContent='已复制';
      } catch {
        const range=document.createRange();
        range.selectNodeContents(code);
        getSelection().removeAllRanges();
        getSelection().addRange(range);
        button.textContent='已选中，请手动复制';
      }
      setTimeout(()=>button.textContent='复制',2400);
    };
    head.append(button);
    pre.before(box); box.append(head,pre);
  }
  const back=one('#back');
  function updateBack(){back.hidden=scrollY<360}
  window.addEventListener('scroll',updateBack,{passive:true});
  updateBack();
  // Windows file associations can discard URI fragments. Its cache file
  // name carries the initial topic; later links and reloads keep their hash.
  const initial = location.pathname.match(/\/mini-remote-help-([a-z-]+)\.html$/);
  if (!location.hash && initial && initial[1] !== 'top' && document.getElementById(initial[1])) {
    location.replace('#'+initial[1]);
  }
})();
