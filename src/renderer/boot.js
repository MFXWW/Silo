/* 自举：在首帧之前套用上次的主题与材质，避免窗口早早显示后闪一下默认样式 */
(function () {
  try {
    var ui = JSON.parse(localStorage.getItem('silo.ui.v1') || '{}');
    var src = ui.themeSource;
    var theme =
      src === 'light' || src === 'dark'
        ? src
        : window.matchMedia('(prefers-color-scheme: dark)').matches
        ? 'dark'
        : 'light';
    var d = document.documentElement;
    d.dataset.theme = theme;
    d.dataset.material = ui.material === 'glass' ? 'glass' : 'acrylic';
  } catch (e) {}
})();
