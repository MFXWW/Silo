Silo {{VERSION}}（Windows 10 / 11 · x64）
============================================

【启动】
  双击 Silo.exe。免安装、无需 Node 运行时；整个文件夹可以随意移动（含 U 盘），
  目录内文件请勿单独删除或挪动。

  Windows 11 自带 WebView2 运行时；Windows 10 若提示缺少 WebView2，请先安装：
  https://developer.microsoft.com/microsoft-edge/webview2/

【数据位置】
  优先使用 exe 同级的 data\（便携），目录不可写时自动回退到 %APPDATA%\Silo\data。
  以下文件在需要时创建，不一定首次启动就全部出现：
    config.json    首次保存设置后生成（API Key 经 DPAPI 加密，不以明文落盘）
    sessions.json  首次保存任务后生成
    images\        首次添加图片后生成
    window.json    关闭窗口时保存位置大小
    app.log        启动时写入启动日志

【修改设置】
  在应用里按 Ctrl+, 直接修改并即时生效；也可运行本目录的 configure-silo.bat：
    "configure-silo.bat" show
    "configure-silo.bat" set model deepseek-flash
    "configure-silo.bat" key

【键盘】
  Ctrl+B 侧栏（空白处 Shift+Tab 同效）/ Ctrl+K 命令面板 / Ctrl+, 设置 / Ctrl+/ 快捷键 / Esc 停止或关闭浮层。

【提示】
  首次运行若被 Windows SmartScreen 拦截，点「更多信息 → 仍要运行」。
