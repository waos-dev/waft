# waft-embedder-android/src

Host implementation. Flutter analogue: the engine's Android embedder under
`shell/platform/android`, whose activity and view are written in Java.

## Identical

- keyboard_map.rs → the Android embedding's `KeyboardMap.java`
- local_time.rs → the Dart VM's `OS::GetTimeZoneOffsetInSeconds` and `OS::GetTimeZoneName` on Linux (`os_linux.cc`), which `DateTime`'s natives call

## native_activity.rs / app_thread.rs / host.rs → the Android embedder's `FlutterActivity` and `FlutterActivityAndFragmentDelegate`

- Change: the app runs on a thread of its own, started with the process's first activity and kept for the process, which every activity's callbacks hand their events to from Android's main thread, each activity a view of the one app; where Flutter's activity owns an engine of its own, destroyed with it unless the engine is cached.
  Reason: design — one app per process, whose views are its activities' windows, as a desktop app's are its windows.
  Affect: an activity finished by Back or by the system takes its view with it while the app runs on, and the activity Android makes next, in the same process, is a new view of the running app rather than a new start of it.

- Change: an activity Android destroys without finishing it, for a configuration change the manifest does not absorb or under "Don't keep activities", saves its view's id with a value made fresh in each process, and the activity made in its place attaches to that view, which was kept without a window; Flutter keeps its plugins attached across a configuration change but destroys an engine that is not cached with its activity.
  Reason: design — the view is the app's, not the activity's, and only the activity's window goes.
  Affect: the app's state, a scrolled list or a typed text, stays through "Don't keep activities"; an activity brought back after its process died starts a new view, as the saved value is another process's.

- Change: at each refresh of the display the input waiting in the views' queues is read before the frame is decided and drawn.
  Reason: platform — the input and the refresh reach the app's loop from Android's main thread, and a pass may have read the queues before either came, where Android's `Choreographer.doFrame` runs its input callbacks before its frame.
  Affect: a touch that arrived before a refresh moves that refresh's frame, not the next one.

## vsync.rs → the Android embedder's `VsyncWaiterAndroid` and `VsyncWaiter.java`

- Change: the display's refresh is heard from the main thread's `Choreographer`, by Waft's frame callback `rs.waft.WaftVsync`, on every release, where Flutter's engine hears it so only without `AChoreographer` and otherwise by that on its UI thread; in a package without the class it is heard by `AChoreographer` on the app's thread.
  Reason: platform — Android hands a touch's moves to the app's input queue once a refresh from the main thread's choreographer, before its frame callbacks, and the app runs on another thread, whose own choreographer fires beside them.
  Affect: the refresh arrives after that frame's resampled touches have been queued (removing the cross-thread race where frames could stand still and later jump twice); the app's frames wait for a main thread that is held up.

## lifecycle.rs → the Android embedder's `LifecycleChannel` and `FlutterActivityAndFragmentDelegate`

- Change: the app's lifecycle state is its most forward activity's, with the focus while any of its activities' windows has it, and detached once no activity is left.
  Reason: design — one app with an activity per task, where Flutter's engine reports its one activity.
  Affect: with one activity the states are Flutter's; with several, the app stays resumed while any of its tasks is in front and pauses only once all are stopped.

## view_requests.rs / task_window.rs → no Flutter counterpart (Flutter's Android embedding has one activity to an engine)

- Change: `Platform::request_view` starts Waft's document activity, `rs.waft.WaftDocumentActivity`, from the application in a task of its own (`FLAG_ACTIVITY_NEW_TASK | NEW_DOCUMENT | MULTIPLE_TASK`), the intent's data the view's initial data and its extras the request's number and a value made fresh in each process, and the activity arrives as the view carrying both; a task Android brings back after the process died arrives as a view the platform gave, with the initial data and no request.
  Reason: platform — a document task is Android's window for one document of an app, a card of its own in Recents, and its intent is all of a request that outlives the process.
  Affect: every request gives a new card in Recents, as a desktop gives a new window, and an app tells a restored card's view by its initial data; a request made while no view of the app has a window fails at once (`view_request_failed`), as Android would block the start without a word.

- Change: every view, the launcher's and each document activity's, is in a window (`View::window`), its activity's task: the title and icon are the task's description, the window's own over the app's switcher description, closing is `finishAndRemoveTask`, minimizing is `moveTaskToBack` and restoring or focusing the view is `ActivityManager.AppTask.moveToFront`, and minimized is having no window from the system; the frame is the view's size at the origin, and moving, sizing, showing, hiding, maximizing and dragging do nothing.
  Reason: platform — a phone sizes and places every task itself, and a task in the background is what a minimized window is on a desktop.
  Affect: an app titles, icons, closes, sends back and brings forward each of its cards, and hears `window_changed` as a task goes to the background and comes back; Recents draws the icon and reads the label out to accessibility but draws no label.

- Change: a view whose activity Android destroyed to make again, and whose task is no longer among the app's (`ActivityManager.getAppTasks`) when a window of the app next takes the focus, is removed.
  Reason: platform — a card swiped away while its activity is destroyed tells no activity.
  Affect: such a view goes when the user next comes back to the app, not when its card was swiped.

## window_insets.rs / view.rs → the Android embedder's `FlutterView.onApplyWindowInsets`

- Change: the insets are heard by a listener on the window's decor view, `rs.waft.WaftWindowInsets`, which `WaftActivity` adds, and measured from the window's edges, where Flutter's view overrides `onApplyWindowInsets` itself and is told what is left of them where it was laid out.
  Reason: platform — `NativeActivity` hands its native code the window's whole surface and no Java view of it, and tells it only the rectangle its content was laid out in, which does not say the bars from the keyboard.
  Affect: an app draws behind the status bar and the navigation bar on every release, each reported as view padding, as a Flutter app does once its window is edge to edge; under the bare `NativeActivity` the bars are what the content rect leaves of the window, and no keyboard is known.

- Change: the cutout's bounds, the display's corner radii and the caption bar, which `onApplyWindowInsets` also reads, are not read.
  Reason: design — `ViewMetrics` carries the three paddings and the system gesture insets alone.
  Affect: `MediaQuery.displayFeatures` is empty, so an app cannot tell where the cutout is.

- Change: the keyboard's inset arrives once, at its full height, as the keyboard starts to show, and goes as it starts to hide; Flutter's `ImeSyncDeferringInsetsCallback` reports it frame by frame with the keyboard's animation.
  Reason: design — not ported yet.
  Affect: what sits above the keyboard jumps to its place while the keyboard slides.

## text_input.rs / editor_info.rs → the Android embedder's `TextInputPlugin`, `InputConnectionAdaptor` and `ListenableEditingState`

- Change: the keyboard edits text through Waft's own view, `rs.waft.WaftTextInput`, which `WaftActivity` adds beside `NativeActivity`'s content view and which holds the field's value on the main thread, while the app's thread hands it the framework's calls and hears the keyboard's changes once a batch of edits ends; Flutter's keyboard talks to the `FlutterView` that also draws and takes touches.
  Reason: platform — a keyboard edits only through the `InputConnection` of a focused Java view, which `NativeActivity`'s content view does not give, and it must be answered on the main thread at once, where the app's thread runs the framework.
  Affect: an app built by waft-cli opens the keyboard for a focused field and is typed into; under the bare `NativeActivity` no keyboard opens and a field stays empty.

- Change: the keyboard connects again where the field's configuration changed or the framework replaced its text or composing region, as for an `EditText` whose text is set; Flutter's plugin connects it again at each new client and where the framework changed the composing text.
  Reason: platform — `start` is the attach, the show and the configuration update at once, so a configuration update is told by what changed.
  Affect: a field whose configuration changes while the keyboard is up has the keyboard connect again.

- Change: a keyboard that asks for them (`requestCursorUpdates`) is told where the caret and the composing text are on the screen, the composing text's one rect as each of its characters', and nothing of either once it is scrolled out of the field; Flutter's plugin answers with the selection and the composing text alone, without a place.
  Reason: design — the framework already tells every host both rects and the field's transform, and `CursorAnchorInfo` takes them.
  Affect: a keyboard that floats its candidates, as one does while a physical keyboard types, shows them beside the text being composed.

## mouse_cursor.rs / view.rs → the Android embedder's `MouseCursorPlugin`

- Change: the pointer's icon is set through `WaftActivity`, on its window's decor view, and again on each activity Android makes for the view.
  Reason: platform — only a view gives the pointer an icon, and `NativeActivity` hands its native code none.
  Affect: under the bare `NativeActivity` the pointer stays the arrow.

## chrome.rs / view.rs → the Android embedder's `PlatformPlugin`

- Change: the system bars' style, and whether they hide, are the view's (`SystemBars::set_overlay_style`, `hide`, `show`, from `ViewDelegate::system_bars`), applied to its activity's window and again to each activity Android makes for the view, and the app's switcher description is what every view's task shows where its window has no title of its own; Flutter's plugin styles its one activity's window and applies its style again as the activity resumes.
  Reason: platform — each activity's window has its own bars, and each task its own card.
  Affect: two tasks of one app keep their own bars' style and their own card.

## platform.rs

- Change: what names no view and needs an activity, the notification permission's question and a file dialog given no parent, goes to the activity of the view whose window has the focus, else of one whose window is on screen, and fails while none is; a file dialog given a parent starts from that view's activity; a link or a file opens from the application in a task of its own.
  Reason: platform — only an activity shows a picker or a permission question and gets its answer, and no activity's task is the one a link the app opens belongs to.
  Affect: a picker shows over the task it was asked from, and a link opens as a card of its own in Recents.

- Change: haptics are absent, and the platform answers that it has none.
  Reason: platform — haptics are a Java API that needs an activity of the app's own.
  Affect: a widget that would buzz stays silent. The framework's own fallbacks run, rather than a capability that silently does nothing.

## clipboard.rs

- Change: the clipboard is `ClipboardManager` through JNI: its clip listed from its description as one item, read as text, HTML, a URI and the URI's content, and written as text with HTML beside it only, a sensitive copy marked so and one that expires cleared by the host.
  Reason: platform — every other form, and a form produced when pasted, is a content provider's, which is Java code of the app's own.
  Affect: text copies and pastes with other apps, and an image another app copied can be read, but the app cannot copy an image or a file.

- Change: the app hears the clipboard changed as the activity takes the focus, by the clip's time, its own writes counted as seen, and when a copy of its own expired and was cleared.
  Reason: platform — Android tells changes only to a listener Java code provides.
  Affect: a copy another app makes while this one is in front is heard at the next focus.

- Change: a copy that expires is cleared by the host's loop, which wakes for it as it wakes for the app's timers, if the clip is still the app's.
  Reason: platform — Android has no expiry an app can set.
  Affect: a copy whose app quits before its time stays on the clipboard.

## file_dialogs.rs → `file_selector_android`

- Change: the file dialogs are the Storage Access Framework's pickers (`ACTION_OPEN_DOCUMENT`, `ACTION_CREATE_DOCUMENT`), started by the activity for a result, which Waft's one Java class, `rs.waft.WaftActivity`, hands to native code; under another activity the dialogs are `None`.
  Reason: platform — `NativeActivity` forwards no activity result to native code, which `file_selector_android` gets from its plugin's Java.
  Affect: an app built by waft-cli has file dialogs; one run under the bare `NativeActivity` has none.

- Change: each pick is opened as it is answered, `"rw"` when the app asked to write and `"r"` otherwise, its permission taken as persistable: a handle where the document seeks, a stream where the provider answers a pipe, where `file_selector_android` copies the document into the app's cache and answers the copy's path.
  Reason: platform — a document has no path, and a copy could not be written back.
  Affect: an app writes a picked document in place, and reads a pipe through once.

- Change: the pickers pass `FileType::mime_types` through directly without mapping `extensions` through `MimeTypeMap`; if any requested `FileType` leaves `mime_types` empty, the open picker widens to `*/*`. An initial folder and a confirming label are not taken.
  Reason: platform — Android's pickers filter by MIME type alone, and guessing MIME types from extensions silently hides custom extensions (such as `.wapk`) whenever mixed with a system-known extension.
  Affect: a caller that wants MIME filtering on Android sets `mime_types` on each `FileType`; leaving `mime_types` empty on any type lets the user pick any file.

- Change: a folder pick is the document tree `ACTION_OPEN_DOCUMENT_TREE` answers, its permission taken as persistable, as a `FolderHandle` over `DocumentsContract`: listed by its children, a child file opened as a picked document is, a child folder as another handle, and files and folders made by `createDocument` when writable; `file_selector_android` answers no folder there.
  Reason: platform — a document tree has no path, and its documents are reached through the provider alone.
  Affect: an app lists, reads and, when it asked to write, makes files in a folder the user picked.

## opener.rs → `url_launcher_android`

- Change: a link opens through an `ACTION_VIEW` intent on its URI, `ActivityNotFoundException` being no app; a file through an `ACTION_VIEW` intent on the URI Waft's file provider, `rs.waft.WaftFileProvider`, gives it at `<package>.waft.files`, granting the app that opens it reading that URI; revealing a file fails, where `url_launcher_android` opens only URIs.
  Reason: platform — no other app reads the app's storage by path, and Android has no file manager that shows a file in its folder; androidx's `FileProvider` comes with a Gradle dependency the package does not have, so the provider is Waft's own, which waft-cli compiles and declares, not exported.
  Affect: an app built by waft-cli opens its own files in another app; without the provider opening a file fails.

- Change: `can_open_link` is `resolveActivity`'s answer, `None` from Android 11 for a scheme the manifest's `<queries>` does not name, which the application's meta-data `rs.waft.queried_schemes` lists, where `canLaunchUrl` answers false.
  Reason: platform — from Android 11 an app sees only the apps its `<queries>` names.
  Affect: an app built by waft-cli is answered for `http`, `https` and `mailto`.

## intents.rs / open_requests.rs → the Android embedder's `FlutterActivity` intent handling

- Change: the intent the activity started with and each one `onNewIntent` brings, which `WaftActivity` hands on, reach the client as `open_requested` when they are `ACTION_VIEW`: a `content://` document opened as a picked one is, to write where the intent grants writing, a `file://` URI as a path, and any other URI as a link; Flutter's activity hands them to its route and its plugins.
  Reason: platform — `NativeActivity` keeps `onNewIntent` to itself, and a document has no path.
  Affect: an app opened with a document reads it as it reads a pick; under the bare `NativeActivity` only the intent it started with comes.

## notifications/ → `flutter_local_notifications`' Android implementation

- Change: a notification is built by Waft's notification receiver, `rs.waft.WaftNotificationReceiver`, from a `Bundle` the host fills, and shown with `NotificationManager.notify` under its string id as the tag, so posting the id again replaces it, on one of two channels the receiver makes, "Notifications" and "Silent notifications", both `IMPORTANCE_HIGH` and the silent one without sound or vibration; `flutter_local_notifications` takes an int id and the channel the app describes.
  Reason: platform — a notification for later is built when its alarm goes off, in a process where the app's native code may not run, so the one builder is Java's, which waft-cli compiles and declares, not exported; Android 8 sets sound by channel, and `setSilent` came only with Android 12.
  Affect: a notification pops up, as the other systems' do, with the app's launcher icon as its small icon and the image as its large icon, fitted to the system's size; the user sees the two channels in the app's settings and may change either.

- Change: a tap on a notification, on one of its buttons, or a reply typed into its `RemoteInput` field starts `WaftActivity` with an intent of the receiver's own action, which the host reads at launch and from `onNewIntent` (`intents.rs`) and hands on as `notification_activated`; a button or a reply also takes the notification away.
  Reason: platform — `NativeActivity` keeps `onNewIntent` to itself, Android before 15 shows a reply as sending until its notification changes, and from Android 12 a receiver a tap reaches may not start the activity.
  Affect: the app hears a tap whether it was running or started by it, and every action, a reply included, brings it to the front; from Android 15 a replied notification stays, showing the reply, until the user dismisses it, as the system holds it past the host's cancel.

- Change: the permission is Android 13's `POST_NOTIFICATIONS`, which waft-cli declares, asked for with `requestPermissions` and answered through `WaftActivity.onRequestPermissionsResult`, with `shouldShowRequestPermissionRationale` telling a refusal the user may still be asked about; before Android 13, or for a package that targets an earlier release, it is `areNotificationsEnabled` alone, with no question.
  Reason: platform — Android tells no app a permission never asked from one refused for good.
  Affect: `state` answers `NotAsked` for a permission refused for good, and asking then answers `Denied` at once, without a question; a post never asks, as `notify` does not, and answers `Denied` until the permission is granted.

- Change: a schedule is an `AlarmManager` alarm whose intent carries the notification to the receiver, exact (`setExactAndAllowWhileIdle`) where the app may set exact alarms, and inexact (`setAndAllowWhileIdle`) where not; waft-cli declares `SCHEDULE_EXACT_ALARM`.
  Reason: platform — from Android 14 an app sets exact alarms only once the user grants it in the app's settings, and the system forgets alarms when the device restarts.
  Affect: a scheduled notification shows whether or not the app runs, late by as much as the system defers it where exact alarms are not granted, and not at all after a restart.

## display.rs / host.rs

- Change: the one screen is the activity's display, numbered by its own id, read when a window arrives and at each configuration change, and the app hears it changed only then; Flutter's embedder numbers it 0 and hears its refresh rate through a display listener.
  Reason: platform — a display listener is a Java interface, which `NativeActivity` gives the app no class to implement.
  Affect: the screen reads 0 on a phone as Flutter's does; a rate the panel changes on its own, with nothing else, is not heard until the next configuration change, and before API 30 the visible frame is the whole screen.

## settings.rs / host.rs → the Android embedder's `FlutterView.sendUserSettingsToFlutter` (`brieflyShowPassword`)

- Change: the system's "Show passwords" (`Settings.System.TEXT_SHOW_PASSWORD`) is read again where the configuration is read and as a window of the app takes the focus; Flutter's view reads it again whenever a `ContentObserver` on the setting fires.
  Reason: platform — a `ContentObserver` is a Java class to extend, which `NativeActivity` gives the app no class to do in.
  Affect: a change the user makes while the app keeps the focus, such as in a settings window beside it, reaches a password field when the app next takes the focus.

## picture.rs / composition/ → the Android embedder's `FlutterSurfaceView`, `PlatformViewsController` and its hybrid composition

- Change: where Waft's device is Vulkan with `VK_ANDROID_external_memory_android_hardware_buffer`, the view's picture is drawn into `AHardwareBuffer`s of its own and shown as the content of a surface control made from the window, with the scene's composition layers beneath it as child surface controls, all in one `ASurfaceTransaction` a frame; on OpenGL ES the view draws through a swapchain on the window and the platform has no compositor, where Flutter's engine draws into the window's surface and shows platform views as Android views or overlay surfaces beside it.
  Reason: platform — a swapchain cannot join the transaction its layers are placed in, so a moved layer would land a frame off its hole; only a device that imports hardware buffers can draw buffers the compositor shows.
  Affect: a composition layer moves with the framework's picture in the same frame on Vulkan; on an emulator or a phone with no Vulkan the app shows no composition layers.

- Change: a frame that paints nothing besides its composition layers is not drawn where a surface control shows each of them exactly, opaque and cut to a rectangle of whole pixels; the view's buffer pool is dropped at once (up to two in-flight buffers may remain until GPU work completes or the grace period ends), and its renderer is dropped once five seconds pass with no frame drawn.
  Reason: platform — SurfaceFlinger shows the composition layers by itself over the window's own surface, and a clear buffer above them would cost the display a blended plane and the app a buffer and multisample scratch of the window's size.
  Affect: a view that only shows composition layers, such as a full-window video, draws nothing and, until it paints, creates no renderer and holds no UI buffer beyond the window's own input backing; the first frame painted after the five seconds takes longer, as the renderer is made again.

- Change: a composition layer is placed by its box, its scale and the bounds of the clips above it (`setPosition`, `setScale`, `setCrop`), with no rotation, shear, rounded or path clip.
  Reason: platform — the NDK places a surface control by an integer position, one scale and an axis-aligned crop alone.
  Affect: a turned layer shows upright over the box around it, and a rounded clip's corners show only as far as the picture above them covers.

- Change: a buffer another replaced, or whose layer went, goes back to its producer once the release fence the system hands over for it has signalled, waited on by a thread of the host's own; Impeller's swapchain takes its buffer back at `OnComplete` and imports the release fence as a semaphore its next draw into the buffer waits on.
  Reason: platform — `OnComplete` arrives before the buffer is free, and a producer's buffer goes back to it through `CompositionLayer::present`'s `released`, which promises it free.
  Affect: a producer gets its buffer back about a refresh after the present that replaced it, and the view draws into a buffer only once the compositor is done with it, so its pool holds a buffer or so more than Impeller's would.

## hardware_buffers.rs / gpu_interop.rs

- Change: buffers are `AHardwareBuffer`s in RGBA8, imported as textures only on a device opened with the import's extensions, which Waft's own is and a device an app opens itself is not; `read_pixels` answers `Unsupported` for a buffer allocated without `cpu_read`, whatever the device's allocator allows.
  Reason: platform — wgpu enables no import of Android's buffers itself, and some allocators refuse a CPU lock of a buffer allocated without a CPU usage.
  Affect: an app draws into a buffer on the renderer's device, and reads back only one it asked to read.

## input.rs

- Change: the pressure range reported with every touch is zero to one, rather than the range the device declares.
  Reason: platform — the engine reads it from the `InputDevice`, which the native glue does not hand out; reaching it needs a JNI lookup per device.
  Affect: a force press on a digitizer whose pressure is not scaled zero to one crosses its thresholds at the wrong pressure. Ordinary taps, drags and flings are unaffected.

- Change: a mouse whose hover ends with no button held is removed, where the engine drops `ACTION_HOVER_EXIT`.
  Reason: design — the desktop hosts remove a mouse that leaves the window, and the framework hears of it no other way.
  Affect: a `MouseRegion` hears its exit as the mouse leaves the window for another, where Flutter's keeps its hover.

- Change: on API 34+, `AMotionEvent_getClassification` (`TWO_FINGER_SWIPE`, `PINCH` with historical `AXIS_GESTURE_PINCH_SCALE_FACTOR`, and `MULTI_FINGER_SWIPE`) is translated into `PointerDeviceKind::Trackpad` pan-zoom streams keyed by Android input device id (and multi-finger system swipes are suppressed), where Flutter's `AndroidTouchProcessor` handles only buttonless-mouse pans.
  Reason: platform — modern Android touchpads report two-finger scroll and pinch as classified synthetic touch events rather than mouse presses.
  Affect: touchpad scroll and pinch-to-zoom work natively on Android 14+ without colliding with touchscreen touches or leaking 3-finger system swipes.

## Deferred

- Haptics. Trigger: an app that needs them, which is Java code of the activity's own, as Flutter's is.
- The framework's key events, Android's keys mapped to Flutter's: until then every key but back is left to the text input view, which types it into the field that takes text, deleting, moving the caret and acting on enter as Flutter's framework would, and to the system, which sets the volume. Trigger: a shortcut, such as select all, or an app that reads keys on Android.
- The keyboard's own cut, copy, paste and select all, the images it commits, autofill, hint locales and the delta model, which Flutter's text input plugin takes. Trigger: an app that needs one.
- The predictive back gesture, with its peek animation, whose registration (`OnBackInvokedCallback`) `ViewDelegate::set_framework_handles_back` would drive; the host asks `pop_route(view)` on the spot, so it drops that notice. Trigger: a Java activity that registers with the system's back callback; the plain back button already pops.
- Deep links, which Flutter carries beside the back button. Trigger: an app that opens on a route the system names.
- A window moved and sized by the app, and whether one is occluded, as Android's desktop windowing would allow. Trigger: an app that manages its windows on Android in desktop windowing.

## key_embedder_responder.rs → the Android embedding's `KeyEmbedderResponder.java`, with `KeyboardManager.CharacterCombiner`

- Change: each key is sent to the framework through `EmbedderClient::key_data`, whose answer comes back at once, and the host answers its input queue with it, where Flutter's responder sends `KeyData` over a channel and answers the key later.
  Reason: platform — the framework is on the host's thread and answers each key before `key_data` returns.
  Affect: none a key's sender sees: a key the framework left goes on to the window's views, the text input's among them, as Flutter redispatches it.

- Change: an event with no codes, or a key's up whose down the framework never heard, is not sent and is answered as not handled, where Flutter sends an empty synthesized event and answers it handled.
  Reason: platform — `key_data` takes real events alone, and a key nobody handled is better left to the views than dropped.
  Affect: such a key goes on to the window's views, where Flutter swallows it.

- Change: the responder reads its event as plain values, with its character from `KeyCharacterMap.get` and a dead key's from `KeyCharacterMap.getDeadChar`, which the host asks Android through JNI.
  Reason: platform — the host reads Android's key events from the NDK's input queue, which carries no character.
  Affect: none.
