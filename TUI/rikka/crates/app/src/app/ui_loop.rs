//! 产品 UI 循环：适配器生命周期、帧与事件泵、退出

use std::collections::BTreeSet;
use std::error::Error;
use std::thread;
use std::time::{Duration, Instant};

use tui_adapter::{AdapterOptions, AdapterSpec, start};
use tui_input::{InputRouter, RouteContext};
use tui_model::{PromptDelivery, RequestId, SessionId, caps};
use tui_render::Frame;
use tui_shell::Shell;
use tui_terminal::{TerminalOptions, TerminalSession};
use tui_ui::{FilePickMode, Ui, set_language, shell_error};

use crate::app::actions::{self, BranchLaunches, PendingStart, PendingStarts};
#[cfg(feature = "media")]
use crate::app::bridge::apply_media_events;
use crate::app::bridge::{apply_change, drain_events, send_catalogs};
use crate::app::logo;
use crate::config;
use crate::config::settings::{
    ConfigSave, apply_keymap_overrides, resolve_language, settings_view,
};
#[cfg(feature = "media")]
use crate::config::settings::{image_geometry, image_policy, media_mode, media_setting};
use crate::host::clock::{LocalTime, now_ms};
use crate::host::notifications::flush_notifications;
use crate::io::branch::{BranchHub, BranchOutcome};
use crate::io::clipboard::ClipboardImages;
use crate::io::git_snapshot::FsHub;
#[cfg(feature = "media")]
use crate::io::media;
use crate::io::native_picker::NativePicker;
use crate::io::reveal;
use crate::io::upload::Uploads;

pub(crate) enum RunOutcome {
    Done,
    /// 终端已恢复，由入口用这组启动参数重新开始一次启动流程
    Restart(config::startup::KernelLaunch),
}

pub(crate) fn run(
    spec: AdapterSpec,
    mut loaded: config::LoadedConfig,
    startup: config::startup::StartupCatalog,
    #[cfg(feature = "media")] image_protocol: Option<config::ImageProtocolSetting>,
    local_time: LocalTime,
) -> Result<RunOutcome, Box<dyn Error>> {
    #[cfg(feature = "media")]
    let avatar =
        config::validate_avatar(&loaded.config.ui.avatar).map_err(std::io::Error::other)?;
    let handle = start(&spec, AdapterOptions::default())?;
    let mut shell = Shell::new(handle.info.clone(), handle.capabilities.clone());
    // 注入清单在发任何请求之前装好：首个会话的 `session.create` 就要带上它
    let inject = crate::config::inject::load();
    for warning in &inject.warnings {
        eprintln!("agent-tui: {warning}");
    }
    shell.set_inject_catalog(inject.mcp, inject.roots);
    if shell.state.has(caps::SESSIONS_LIST)
        && let Ok(request) = shell.list_sessions()
    {
        let _ = handle.commands.send(request);
    }
    send_catalogs(&mut shell, &handle);

    set_language(resolve_language(loaded.config.ui.language));
    let themes = config::load_themes(&loaded);
    for warning in &themes.warnings {
        eprintln!("agent-tui: {warning}");
    }
    // 主题文件缺失时 load_themes 回落 purple；配置值也要对齐到实际生效的主题，
    // 否则设置屏显示、切换起点与后续写回都会继续带着已删除的名字
    loaded.config.ui.theme = themes.selected.name.clone();
    let mut ui = Ui::new();
    ui.set_kernels(startup.groups.iter().map(|group| tui_ui::KernelEntry {
        id: group.id.clone(),
        description: group.description.clone(),
    }));
    #[cfg(feature = "vim")]
    ui.set_vim(loaded.config.ui.vim);
    #[cfg(feature = "media")]
    ui.set_avatar(avatar);
    ui.set_logo(logo::product_logo());
    ui.set_host_tools(crate::host::rcip::registry().iter().map(|tool| {
        (
            tool.name,
            tui_ui::HostTool {
                kind: tool.kind,
                key_field: tool.key_field,
            },
        )
    }));
    ui.set_theme_catalog(themes.choices);
    ui.set_theme(themes.selected.theme);
    #[cfg(feature = "media")]
    {
        ui.set_media_mode(media_mode(&loaded.config.ui));
        ui.set_image_geometry(image_geometry(&loaded.config.ui.image));
    }
    ui.set_file_picker_size_column(loaded.config.ui.file_picker.show_size);
    ui.set_syntax(loaded.config.ui.syntax.enabled());
    ui.set_utc_offset(local_time.offset_seconds());
    ui.set_system_info(crate::host::system::collect());
    ui.set_settings(settings_view(&loaded, &spec));
    #[cfg(feature = "media")]
    let mut media = media::MediaHub::new(handle.limits.max_blob_bytes);
    // 落地页 Logo：自有资产、固定格盒，同步解析进本地缓存
    #[cfg(feature = "media")]
    let mut logo_resolver = tui_media::image::ImageResolver::new();
    let fs_hub = FsHub::new();
    let branch_hub = BranchHub::new(config::worktree_root());
    // 编排宿主：本次没有生产调用入口，只负责观测事件、执行效果与收副作用
    let mut orch = crate::orch::host::OrchHost::new(
        loaded.config.orch.policy(),
        Box::new(crate::orch::worktree::WorktreeHub::new(
            config::worktree_root(),
        )),
        Box::new(crate::orch::catalog::BranchCatalogHub::new()),
    );
    let mut branch_launches = BranchLaunches::default();
    let mut clipboard_images = ClipboardImages::new();
    let mut uploads = Uploads::new();
    let native_picker = NativePicker::new();
    let mut keymap = tui_shell::default_keymap();
    apply_keymap_overrides(&mut keymap, &loaded.config.keys);
    ui.set_keymap(keymap.clone());
    let mut router = InputRouter::<tui_shell::Action>::new(keymap);
    let mut frame: Option<Frame> = None;
    let mut pending_start = PendingStarts::default();
    let mut pending_notifications = Vec::new();
    let mut notified_turns = BTreeSet::new();
    let mut notified_requests: BTreeSet<(SessionId, RequestId)> = BTreeSet::new();
    let mut config_save = ConfigSave::default();
    let mut exit_code = None;
    let mut quit = false;
    let mut shutdown_requested = false;
    let mut restart: Option<config::startup::KernelLaunch> = None;
    {
        let mut options = TerminalOptions::default();
        options.mouse = options.mouse && loaded.config.ui.mouse;
        #[cfg(feature = "media")]
        {
            options.image_protocol = image_protocol
                .unwrap_or(loaded.config.ui.image.protocol)
                .protocol();
            options.image_policy = image_policy(&loaded.config.ui.image);
            options.image_cell_px = loaded.config.ui.image.cell_px;
        }
        // 三方库会直接写 stderr（ratex-unicode-font 的字体发现等），备用屏里
        // 不经过帧缓冲会糊到帧上；进屏前收进日志，终端会话 Drop 后再还原
        let _stderr = crate::host::stderr::redirect().ok();
        let mut terminal = TerminalSession::enter_with(options)?;
        #[cfg(feature = "media")]
        {
            let initial_image = terminal.image_support();
            ui.set_image_protocol(initial_image.protocol);
            ui.set_image_cell_px(terminal.cell_px());
        }
        terminal.mark_dirty();
        // 只要有事件进来就整帧重新合成；画面上有没有变化交给终端按格 diff
        let mut needs_frame = true;
        let mut last_size = (0u16, 0u16);
        loop {
            let size = terminal.size()?;
            // 信号线程可能已经把终止标志置上，但输入队列丢掉了那条事件
            if tui_terminal::signal::terminate_requested() {
                quit = true;
            }
            let now = now_ms();
            // 绑定结算出的命令可能来自 attach/show/sync：进渲染前先执行
            let pending = ui.take_pending_actions();
            if !pending.is_empty() {
                actions::apply(
                    pending,
                    &mut shell,
                    &handle,
                    &mut ui,
                    &mut orch,
                    &mut clipboard_images,
                    &mut uploads,
                    &mut terminal,
                    &mut pending_start,
                    &mut branch_launches,
                    &branch_hub,
                    &native_picker,
                    &mut quit,
                    &mut loaded.config,
                    &local_time,
                    &mut config_save,
                    &startup,
                    &mut restart,
                    &mut pending_notifications,
                );
                needs_frame = true;
            }
            if restart.is_some() {
                break;
            }
            // 会话被删掉：宿主自己持有的字节、在途拉取与解析缓存跟着丢
            let forgotten = ui.take_forgotten_sessions();
            #[cfg(feature = "media")]
            for session in &forgotten {
                media.forget_session(session);
            }
            for session in &forgotten {
                uploads.forget_session(session);
            }
            // 文件树的 git 快照：提交本帧攒下的请求，收回已完成的快照
            for (root, request) in ui.take_files_git() {
                fs_hub.submit(root.as_ref(), request);
            }
            while let Some(result) = fs_hub.try_result() {
                let _ = ui.files_git_ready(&result.root, result.request, result.result);
                needs_frame = true;
            }
            // 分支 worker 的结果：列表开浮层，落地结果建会话或还原草稿
            while let Some(result) = branch_hub.try_result() {
                if let BranchOutcome::List {
                    dir,
                    result: Ok(catalog),
                } = &result
                {
                    orch.remember_branches(dir, crate::orch::catalog::branch_catalog(catalog));
                }
                actions::apply_branch_result(
                    result,
                    &mut shell,
                    &handle,
                    &mut ui,
                    &mut pending_start,
                    &mut branch_launches,
                );
                needs_frame = true;
            }
            // 剪贴板读图：worker 里读好，主线程只负责落 chip 或提示
            while let Some(paste) = clipboard_images.try_result() {
                match paste.result {
                    Ok(image) => {
                        let _ = ui.attach_image(&paste.session, image.bytes, image.mime);
                    }
                    Err(tui_terminal::ClipboardImageError::TooLarge) => ui.image_oversized(),
                    Err(tui_terminal::ClipboardImageError::Remote) => ui.image_remote(),
                    Err(tui_terminal::ClipboardImageError::Unavailable) => ui.image_missing(),
                }
                needs_frame = true;
            }
            // 系统文件选择器：对话框在 worker 里挂到关闭，选中或失败都回选择器自己
            while let Some(result) = native_picker.try_result() {
                let _ = ui.system_pick_done(result.request, result.result);
                needs_frame = true;
            }
            // 资源管理器定位：路径已经在主线程定好，起进程不影响帧
            for path in ui.take_files_reveal() {
                reveal::open(&path);
            }
            // 折叠集合按本帧宽度先刷新，sync 的请求对账与随后的渲染才不会有上一帧的残影
            ui.set_viewport(size.0);
            // 标题跟焦点列：会话标题或屏名；同一个标题不会再写 OSC
            terminal.set_title(&ui.window_title(&shell.state))?;
            #[cfg(feature = "media")]
            {
                let image = terminal.image_support();
                let cell_px = terminal.cell_px();
                if ui.image_protocol() != image.protocol || ui.image_cell_px() != cell_px {
                    ui.set_image_protocol(image.protocol);
                    ui.set_image_cell_px(cell_px);
                    needs_frame = true;
                }
                // 编码 worker 落地后要补一帧，载荷才会真正发出去
                if terminal.poll_images() {
                    needs_frame = true;
                }
            }
            // Logo 的图片槽：协议或格像素变了才重新解析，失败按回退链下行
            #[cfg(feature = "media")]
            for job in ui.logo_image_jobs() {
                match logo::resolve(&mut logo_resolver, &job, terminal.cell_px()) {
                    Ok(surface) => {
                        let _ = ui.set_logo_art(job.slot, surface);
                    }
                    Err(_) => {
                        let _ = ui.logo_art_failed(job.slot);
                    }
                }
                needs_frame = true;
            }
            #[cfg(feature = "media")]
            while let Some(result) = media.try_result() {
                if result.prefetch {
                    // 预取只落溢出池：不进热层，也不动任何一行
                    if let Ok(artwork) = result.artwork {
                        ui.media_warm(&result.session, result.key, artwork, result.cells);
                    }
                    continue;
                }
                match result.artwork {
                    Ok(artwork) => {
                        ui.media_ready(&result.session, result.key, artwork, result.cells)
                    }
                    Err(error) => ui.media_failed(&result.session, result.key, error),
                }
                needs_frame = true;
            }
            // 底角 cwd 选择器的结果只用于下一次新建会话
            if let Some(pick) = ui.take_file_pick()
                && pick.mode == FilePickMode::Dir
            {
                ui.set_launchpad_cwd(pick.path);
                needs_frame = true;
            }
            if needs_frame
                || frame.is_none()
                || last_size != size
                || ui.wants_frame(&shell.state, size.0, now)
            {
                // 对账可能换焦点或开窗；整帧按最新状态重新合成，终端按格 diff 只发变化
                let _ = ui.sync(&shell.state);
                let mut next = ui.render(&shell.state, size.0, size.1, now);
                // 正文贴边拖选：滚动后的这一帧已含新露出来的行，把选区端点钉上去
                router.extend_drag(next.texts());
                let mut spans = router.selection().spans(next.texts());
                spans.extend(ui.selection_spans(&shell.state, &next));
                if !spans.is_empty() {
                    next.highlight(&spans, ui.theme().selection());
                }
                terminal.draw_frame(&next)?;
                frame = Some(next);
                last_size = size;
                needs_frame = false;
                // 本轮发射产生的编码结论：失败要换成行内文案，成功只是解除加载态
                #[cfg(feature = "media")]
                {
                    let mut encoded = false;
                    for event in terminal.take_image_events() {
                        let (id, result) = match event {
                            tui_terminal::ImageEvent::Ready { id } => (id, Ok(())),
                            tui_terminal::ImageEvent::Failed { id, error } => (id, Err(error)),
                        };
                        match (media_key(&id), logo::slot_of(&id)) {
                            (Some(key), _) => {
                                let _ = ui.image_encoded(key, result);
                                encoded = true;
                            }
                            (None, Some(slot)) if result.is_err() => {
                                let _ = ui.logo_art_failed(slot);
                                encoded = true;
                            }
                            _ => {}
                        }
                    }
                    if encoded {
                        needs_frame = true;
                    }
                    let requests = ui.take_media_requests();
                    if !requests.is_empty() {
                        for request in requests {
                            let events = media.request(&mut shell, request);
                            apply_media_events(events, &handle, &mut ui);
                        }
                        needs_frame = true;
                    }
                }
            }
            // 预取：每轮一小批，排在上一段的前台请求之后；不依赖这一帧重不重画，
            // 否则空闲的会话永远等不到下一批
            #[cfg(feature = "media")]
            for request in ui.take_prefetch() {
                let events = media.prefetch(&mut shell, request);
                apply_media_events(events, &handle, &mut ui);
            }
            if let Some(event) = terminal.poll_event(Duration::from_millis(16))? {
                // OS 终止信号不进 router：它不是按键，恢复终端由 Drop 完成
                if matches!(event, tui_input::InputEvent::Signal(_)) {
                    quit = true;
                } else {
                    needs_frame = true;
                    let info = ui.route_info(&shell.state);
                    let context = RouteContext {
                        overlays: &info.overlays,
                        screen: info.screen,
                        editing: info.editing,
                        edit_keys: info.edit_keys,
                        allow_hover: true,
                        caret: info.caret.as_ref(),
                    };
                    if let Some(frame) = frame.as_ref() {
                        let effects = router.handle(&event, frame, &context, Instant::now());
                        #[cfg(feature = "media")]
                        let media_before = ui.media_mode();
                        // 前端事件可能刚开了请求：先对账，这一批按键才落到新窗口上
                        let _ = ui.sync(&shell.state);
                        let outcome = ui.dispatch(&shell.state, &effects);
                        #[cfg(feature = "media")]
                        if ui.media_mode() != media_before {
                            loaded.config.ui.media_mode = media_setting(ui.media_mode());
                            config_save.touch(now);
                        }
                        actions::apply(
                            outcome.actions,
                            &mut shell,
                            &handle,
                            &mut ui,
                            &mut orch,
                            &mut clipboard_images,
                            &mut uploads,
                            &mut terminal,
                            &mut pending_start,
                            &mut branch_launches,
                            &branch_hub,
                            &native_picker,
                            &mut quit,
                            &mut loaded.config,
                            &local_time,
                            &mut config_save,
                            &startup,
                            &mut restart,
                            &mut pending_notifications,
                        );
                    }
                }
            }
            if quit || restart.is_some() {
                break;
            }

            handle.expire(Instant::now());
            if drain_events(
                &handle,
                &mut shell,
                &mut ui,
                &mut orch,
                &mut pending_notifications,
            ) {
                needs_frame = true;
            }
            while let Ok(reply) = handle.replies.try_recv() {
                needs_frame = true;
                let reply_id = reply.id;
                let upload_command = uploads.is_tracked(reply_id);
                #[cfg(feature = "media")]
                let blob_command = media.is_blob_command(reply_id);
                let mut orch_send = |request: tui_model::AdapterRequest| {
                    let _ = handle.commands.send(request);
                };
                let (mut change, _orch) = orch.settle_reply(reply, &mut shell, &mut orch_send);
                if let Some(reply) = change.manage.take() {
                    actions::apply_manage_reply(&handle, &mut shell, &mut ui, reply);
                }
                // 上传命令的失败先交给上传层：单张重试一次，仍失败才提示并中止
                if upload_command {
                    if let Some(error) = change.last_error.take() {
                        let message = shell_error(&error);
                        let step = uploads.on_failed(&mut shell, message);
                        actions::apply_upload_step(step, &mut shell, &handle, &mut ui, &mut orch);
                    } else if let Some(ack) = change.blob_put.take() {
                        let step = uploads.on_ack(&mut shell, ack);
                        actions::apply_upload_step(step, &mut shell, &handle, &mut ui, &mut orch);
                    }
                }
                #[cfg(feature = "media")]
                if blob_command {
                    if let Some(chunk) = change.blob.take() {
                        let events = media.on_chunk(&mut shell, chunk);
                        apply_media_events(events, &handle, &mut ui);
                    }
                    if change.last_error.is_some() {
                        let events = media.command_failed(reply_id);
                        apply_media_events(events, &handle, &mut ui);
                        change.last_error = None;
                    }
                    media.blob_command_done(reply_id);
                }
                // 应答只带命令 id：先按它取出目标列与首句，失败与成功都只清这一条
                let pending = pending_start.settle(reply_id);
                // 编排也用 `session.create` / `session.fork`，但它建的会话不抢当前
                // 对话列：只有 UI 自己发起（登记过目标列）的那次才切过去
                let created = change.created.clone().filter(|_| pending.is_some());
                apply_change(&handle, &mut shell, &mut ui, &mut orch, change);
                ui.catalog_updated(&shell.state);
                if let (Some(session), Some((column, start))) = (created, pending) {
                    // 新建后自动附着：附着失败就留在原屏，切过去只会让人
                    // 以为首句发丢了
                    match shell.attach(&session) {
                        Ok(commands) => {
                            for command in commands {
                                let _ = handle.commands.send(command);
                            }
                            crate::app::bridge::send_session_catalogs(
                                &mut shell, &handle, &session,
                            );
                            ui.clear_pending_selection();
                            if let Some(displaced) = ui.open_chat(&session, column) {
                                shell.detach(&displaced);
                            }
                            match start {
                                Some(PendingStart::Prompt(text)) => {
                                    match shell.prompt(
                                        &session,
                                        text,
                                        PromptDelivery::Steer,
                                        Vec::new(),
                                    ) {
                                        Ok(request) => {
                                            let _ = handle.commands.send(request);
                                        }
                                        Err(error) => ui.send_failed(&shell_error(&error)),
                                    }
                                }
                                Some(PendingStart::Goal {
                                    objective,
                                    token_budget,
                                }) => match shell.goal_set(&session, objective, token_budget) {
                                    Ok(request) => {
                                        let _ = handle.commands.send(request);
                                    }
                                    Err(error) => ui.action_failed(shell_error(&error)),
                                },
                                Some(PendingStart::Skill { skill, text }) => {
                                    match shell.skill_invoke(
                                        &session,
                                        skill,
                                        text,
                                        PromptDelivery::Steer,
                                    ) {
                                        Ok(request) => {
                                            let _ = handle.commands.send(request);
                                        }
                                        Err(error) => ui.action_failed(shell_error(&error)),
                                    }
                                }
                                Some(PendingStart::Fork) => {
                                    ui.fork_done();
                                }
                                None => {}
                            }
                        }
                        Err(error) => {
                            ui.action_failed(shell_error(&error));
                        }
                    }
                }
            }
            // 编排副作用收尾：补历史、worktree 与分支目录结果只进宿主，不投递 UI
            let mut orch_send = |request: tui_model::AdapterRequest| {
                let _ = handle.commands.send(request);
            };
            let _ = orch.settle_loads(&mut shell, &mut orch_send);
            let _ = orch.drain_worktrees(&mut shell, &mut orch_send);
            orch.drain_branches();
            // 通知收在最后投递：本帧产生的派遣、监听与就绪事件一并送回发起会话
            if crate::app::bridge::deliver_orch_notices(&handle, &mut shell, &mut orch, &mut ui) {
                needs_frame = true;
            }
            // 回合已收尾：本回合没有结果要回灌的会话，把扣住的注入单独放行
            if crate::app::bridge::flush_held_events(&handle, &mut shell, &mut ui, &mut orch) {
                needs_frame = true;
            }
            // 刚上传完的附件字节塞进媒体缓存：回显缩略图直接命中，不再 blob.get
            for (session, blob, bytes) in uploads.take_completed() {
                #[cfg(feature = "media")]
                media.remember_blob(&session, &blob, bytes);
                #[cfg(not(feature = "media"))]
                {
                    let _ = (session, blob, bytes);
                }
            }
            if config_save.is_due(now) {
                config_save.flush(&mut ui, &loaded.config, &loaded.path);
                needs_frame = true;
            }
            flush_notifications(
                &mut terminal,
                &ui,
                &shell.state,
                &loaded.config.ui,
                &mut notified_turns,
                &mut notified_requests,
                &mut pending_notifications,
            );
            if let Some(code) = shell.state.adapter_exited {
                exit_code = Some(code);
                break;
            }
        }
        config_save.flush(&mut ui, &loaded.config, &loaded.path);

        if exit_code.is_none() {
            shutdown_requested = true;
            handle.request_shutdown();
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                while let Ok(notification) = handle.events.try_recv() {
                    let _ = shell.apply_event(notification);
                }
                while let Ok(reply) = handle.replies.try_recv() {
                    let _ = shell.apply_reply(reply);
                }
                if let Some(code) = shell.state.adapter_exited {
                    exit_code = Some(code);
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            handle.kill();
        }
    }

    let result = classify_exit(shutdown_requested, exit_code);
    match restart {
        Some(launch) => Ok(RunOutcome::Restart(launch)),
        None => result.map(|()| RunOutcome::Done),
    }
}

/// Only a shutdown we requested makes `Exited(0)` a clean outcome. `None`
/// means the shutdown grace period expired and the child was killed.
fn classify_exit(
    shutdown_requested: bool,
    exit_code: Option<Option<i32>>,
) -> Result<(), Box<dyn Error>> {
    if !shutdown_requested {
        return Err(match exit_code {
            Some(Some(code)) => format!("adapter exited unexpectedly with code {code}").into(),
            Some(None) => "adapter exited unexpectedly after a signal".into(),
            None => "adapter disconnected without an exit status".into(),
        });
    }
    match exit_code {
        Some(Some(0)) | None => Ok(()),
        Some(Some(code)) => Err(format!("adapter exited with code {code}").into()),
        Some(None) => Err("adapter was terminated by a signal".into()),
    }
}

/// 图片 placement 的 id 形如 `media:<key>`；其它图像（图标）不参与媒体状态
#[cfg(feature = "media")]
fn media_key(id: &str) -> Option<tui_media::MediaKey> {
    id.strip_prefix("media:")
        .and_then(|rest| rest.parse::<u64>().ok())
        .map(tui_media::MediaKey)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unexpected_exit_zero_is_a_failure() {
        let error = classify_exit(false, Some(Some(0))).unwrap_err();
        assert!(
            error.to_string().contains("unexpectedly with code 0"),
            "{error}"
        );
        assert!(classify_exit(false, Some(Some(3))).is_err());
        assert!(classify_exit(false, Some(None)).is_err());
        assert!(classify_exit(false, None).is_err());
    }

    #[test]
    fn requested_shutdown_accepts_only_clean_exit() {
        assert!(classify_exit(true, Some(Some(0))).is_ok());
        assert!(classify_exit(true, None).is_ok());
        assert!(classify_exit(true, Some(Some(3))).is_err());
        assert!(classify_exit(true, Some(None)).is_err());
    }
}
