'use strict';
(() => {
  const presets = [
    ['雾灰', '#63758e'], ['蓝色', '#225de9'], ['青绿', '#00b89c'], ['金黄', '#ffcc38'],
    ['粉色', '#f75da2'], ['珊瑚橙', '#ff8066'], ['紫色', '#a25bff'], ['黑白', '#101010']
  ];
  const modes = {system:'跟随系统', light:'浅色', dark:'深色'};
  const system = matchMedia('(prefers-color-scheme: dark)');
  const root = document.documentElement;
  const picker = document.querySelector('#appearance');
  const custom = picker.querySelector('#custom input');
  const summary = document.querySelector('#theme');
  const saved = localStorage.getItem('theme');
  let mode = Object.hasOwn(modes, saved) ? saved : 'system';
  let color = localStorage.getItem('accent');
  if (!/^#[a-f0-9]{6}$/i.test(color)) color = presets[1][1];

  for (const [name, value] of presets) {
    const input = document.createElement('input');
    input.type = 'radio';
    input.name = 'accent';
    input.value = value;
    input.title = name;
    input.setAttribute('aria-label', name);
    input.style.setProperty('--swatch', value);
    custom.parentElement.before(input);
  }

  // Keep accent text legible on both the page and the tinted selection.
  function foreground(hex, dark) {
    const rgb = hex.slice(1).match(/../g).map(v => parseInt(v, 16));
    for (let i = 0; ; i++) {
      const mixed = rgb.map(v => Math.max(0, Math.round(dark ? v + (255 - v) * i / 100 : v - 255 * i / 100)));
      const [r,g,b] = mixed.map(v => v <= 10 ? v / 3294.6 : ((v / 255 + .055) / 1.055) ** 2.4);
      const luminance = .2126 * r + .7152 * g + .0722 * b;
      if (dark ? luminance >= .48 : luminance <= .135) return mixed;
    }
  }

  function apply() {
    const dark = mode === 'system' ? system.matches : mode === 'dark';
    const rgb = foreground(color, dark);
    root.style.colorScheme = dark ? 'dark' : 'light';
    root.style.setProperty('--accent', 'rgb(' + rgb.join(' ') + ')');
    root.style.setProperty('--color', color);
    const preset = presets.find(([,value]) => value === color);
    summary.textContent = modes[mode];
    summary.title = modes[mode] + ' · ' + (preset?.[0] || color);
    picker.querySelectorAll('input[type=radio]').forEach(input => {
      input.checked = input.value === (input.name === 'theme' ? mode : color);
    });
    custom.value = color;
    custom.parentElement.classList.toggle('selected', !preset);
    // The native viewer always has a dark control bar.
    window.__TAURI__.core.invoke('set_theme_icon', {rgb, viewerRgb:foreground(color, true)}).catch(console.error);
  }

  picker.onchange = ({target}) => {
    if (target.name === 'theme') mode = target.value;
    else color = target.value;
    apply();
    userStore.save('theme', mode);
    userStore.save('accent', color);
  };
  window.addEventListener('preferences-ready',()=>{
    const next=localStorage.getItem('theme'),hex=localStorage.getItem('accent');
    if(Object.hasOwn(modes,next))mode=next;
    if(/^#[a-f0-9]{6}$/i.test(hex))color=hex;
    apply();
  });
  system.onchange = () => { if (mode === 'system') apply(); };
  apply();
})();
