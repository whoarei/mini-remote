# 离线使用手册

在仓库根目录执行以下命令。生成器只使用本地文件。首次安装构建依赖需要 npm 仓库或本地缓存。

```sh
npm ci --prefix build/help --ignore-scripts
node build/help/generate.mjs
```

生成的 `dist/mini-remote-help.html` 可以单独复制和离线阅读。脚本覆盖该文件，临时输入写入 `.cache/help/manual.json`。两端的 Tauri 程序在编译时嵌入生成物，Deepin 打包时还会将其安装到 `/usr/share/doc/mini-remote/help.html`。模板和渲染脚本基于 rtd-html-docs，构建无需安装该技能。

## 维护内容

- `docs/help/NN-topic.md` 按数字排序。文件名中的 topic 是章节锚点，一级标题用于目录。二级标题后写 `{#anchor}` 指定稳定锚点。三级标题以 `Windows · ` 或 `Deepin · ` 开头时，所在段落组支持平台筛选，直到下一个二级或三级标题。标题前后留空行。
- 第十章复用 `docs/cli.md`。本地仓库链接和开发环境中的示例地址会转换为离线手册中的文字和演示地址。若增加小节，请在 `generate.mjs` 的 `cliIds` 中注册锚点。版本读取自 `client/tauri.conf.json`，并与 DEB 和 CLI 指南交叉检查。正文中用 `{{VERSION}}` 引用版本。
- 图片放在 `docs/help/images`。独立一行写 `![操作说明](images/windows-example.png "22,40 70,62")`，引号内是按操作顺序排列的百分比坐标，可省略。相邻图片行并排，空行分组。Deepin 图片以 `deepin-` 开头。图片和代码示例都应使用演示数据。
- 「连接」、设置及跨网段添加示例已按 `v0.25.0` 的界面更新。其余截图保留不同版本的示例，图中版本号不代表最低支持版本。Windows 可设置 `MINI_UI_PREVIEW` 后运行 `build/test-tabs.cjs` 和 `build/test-conversations.cjs`，使用 Edge 和模拟 Tauri 接口。后者还会生成 Deepin 共用页面和登录前远控区域的演示图。Linux 上可用 `bash build/test-tauri-linux.sh` 在独立网络、D-Bus 和 Xvfb 中检查实际的 WebKitGTK 窗口。详见[运行与验收](../../docs/operations.md#设备发现与直连验收)。
- 跨网段示例使用两端各自的真实界面和模拟数据。发起端 Office-PC 的本机地址为 `10.2.3.4`，添加窗口填写 `192.168.1.102`。接收弹窗显示来源 `10.2.3.4`。截图文件名以平台区分，`*-direct-add.png` 展示输入目标地址，`*-direct-request.png` 展示收到请求。更新时同时核对地址方向、平台筛选和图注。

## 审核

与 `build/test-tabs.cjs` 一样，Windows 上需要 Edge 和 Node 可解析的 Playwright。生成后运行 `node build/help/test.cjs`。测试时禁止网络请求，用测试对象模拟剪贴板，覆盖搜索、筛选、放大、命令复制、代码块保真和窄屏显示。增删章节、截图或索引时请同步核对测试中的预期数量。

打包后可运行 `node build/help/test.cjs dist/windows-x64/mini-remote.exe`，额外检查指定程序是否内嵌了这次生成的整份手册。发布流程还会比对 DEB 内的 HTML。

另需人工检查新版截图与菜单、显示比例、深色模式、A4 打印分页及系统差异。特别核对哪些权限必须在连接前开启，哪些操作会断开连接或覆盖剪贴板。
