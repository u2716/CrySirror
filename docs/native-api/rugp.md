# rUGP developer reference

[All engines](README.md) · [Adapter](../../crates/crysirror-rugp/README.md)

## Inspected programs

| Generation | Game | Program | SHA-256 |
| --- | --- | --- | --- |
| 1 | 君がいた季節 ～Primary～ (1999) | `Primary.exe` | `56914175652abb8c454f8828cce06d4155279e1c69dd2bf6f04c4d5d5ac87b97` |
| 1 | | `Vm60.dll` | `10e301bf1f84caeb066c6828f3f1a8a57dcd34ee0ebf61678148ecf890140968` |
| 1 | | `rvmm.dll` | `525873c7f6c2f339654b71b10e1047142a8603a4ae18038e9a91a82ff219510f` |
| 1 | | `UnivUI.dll` | `832be21c840078bf8bc505d7659f698b92ef2ea0a881eb492abf98236265ad28` |
| 2 | 君が望む永遠 (2001) | `rugp.exe` | `01cd6f1a8d13273eb873f78abec17fbca6104d1b6b86a752d80cbbdc410d7344` |
| 2 | | `Vm60.dll` | `16a5429f9694b715b902a1329efd401c2e73cdda08740aa291fe357e92f2da16` |
| 2 | | `rvmm.dll` | `a564a92f19d0649969f9902f3d05ca07c0cb182ec3322028c57cef13ee21c34d` |
| 2 | | `UnivUI.dll` | `842ac69cd5c1ccfa41d649f47f8ec4b5c5183c1f287b37e39e047b23d4493cee` |
| 3 | シュヴァルツェスマーケン 殉教者たち (2016) | the program | `5e4f8b611b5677bf053b64b855597275e58ec864bc55ff2c463925e49c94d060` |

A game is one tree of serialized MFC objects. [rugp.rs](../../crates/crysirror-formats-arc/src/rugp.rs) reads the tree and [model.rs](../../crates/crysirror-rugp/src/model.rs) its objects. Scripts are `CRsa` objects. A script is a list of commands, not byte code. An address is the place that a line had in the memory of the original, and jumps go to labels or to the next line of a block.

## Commands

Generations 1 and 2 run in [machine.rs](../../crates/crysirror-rugp/src/machine.rs), generation 3 in [later/machine.rs](../../crates/crysirror-rugp/src/later/machine.rs).

| Command | Generations | Yields |
| --- | --- | --- |
| Say, or parts of a text by numbers | 1–3 | while letters appear and for a key |
| Show a picture in a box | 1–2 | no |
| Change the screen (`CFade…`) | 1–3 | when it is modal |
| Play, stop or fade a sound | 1–3 | when it is modal |
| Send a message to an object | 1–3 | by message |
| Compute, or compare and skip a block | 1–3 | no |
| Label, jump, call, return | 1–3 | no |
| Wait for time or for a medium | 2–3 | yes |
| Several media together | 3 | when it is asked to |

`Compute` numbers are 0 assign, 1 add, 2 subtract, 3 multiply, 4 divide, 5 remainder, 6 assign, 7 as text, `0x40` to `0x47` compare numbers, `0x50` assign a reference, and `0x51`, `0x52` compare references.

## Messages

Scripts call the objects of the program by messages named `OM_…`. Every message that the programs name has a handler: 86 in generations 1 and 2 and 306 in generation 3. The scripts of the three games send 48 and 75 of them. The others follow the code of the programs, but no known script shows them at work.

A message with another name stops a game of generation 1 or 2. In generation 3, an unknown name or an unknown operation of a message is written to the log with its script and line, and the diagnostics of the player list it under `missing`.

### Generations 1 and 2

[messages.rs](../../crates/crysirror-rugp/src/messages.rs), [extra.rs](../../crates/crysirror-rugp/src/extra.rs) and, for the `EXCL_Kn…` messages of 君が望む永遠, [kn.rs](../../crates/crysirror-rugp/src/kn.rs) handle:

`AccessGetValue`, `AccessWrite`, `AddImage`, `AddSelecter`, `AddSelecterUserDataFace`, `AllDisableSelecter`, `AllEnableSelecter`, `AllIgnoreSelecter`, `AnswerUserSelect`, `AskUserSelect`, `AskUserSelectEx`, `BeginSequenceThread`, `BodyScroll`, `BoxScroll`, `ChangeSelecterStatus`, `ChangeSetting_SeenMsgSkip`, `ChangeUucPriority`, `CloseSoftKeyboard`, `DeleteChar`, `DeleteUucFile`, `Disable`, `DrawRect`, `DrawTextObj`, `Enable`, `EnableSelecter`, `ExecVramAnimation`, `GetAsyncKeyState`, `GetNumberOfFonts`, `GlidSetPos`, `InputDisable`, `InputEnable`, `InsertChar`, `Invisible`, `LoadAndExecUserData`, `LoadImage`, `LoadImageArea`, `LoadVramAnimation`, `NeedWritebackToGameDatabase`, `OffAutoUpdate`, `OpenSoftKeyboard`, `OutputExternalFileAsBmp`, `OwnerDrawSbm`, `PlayVoice`, `PollGetKeyInfo`, `RemoveFitImage`, `RemoveOffAutoUpdate`, `RemoveReferencedImage`, `RemoveSprite`, `RemoveStyleOthers`, `RequestLoadGame`, `RequestSaveGame`, `SetBodySize`, `SetBoxPos`, `SetFitImage`, `SetMsgOutputSpeed`, `SetMsgSeenFlag`, `SetSelecterByDatabase`, `SetSprite`, `SetString`, `SetStyleOthers`, `SetUucNavigateString`, `StartLayerEffect`, `StopAllSequenceThread`, `StopLayerEffect`, `StopXsFade`, `StoreFrameImage`, `UpdateAllView`, `Visible`, `VmmFinishByUser`.

These do nothing here:

| Messages | Reason |
| --- | --- |
| `KeyDown`, `PaintObject` | No object of the program takes them. |
| `LoadAccumlator`, `TriggerUucUndoSave` | The original does nothing either, or only prepares work. |
| `CacheGameDatabase`, `FrameBufferSizeChanged`, `Resize`, `RvmmSettingChanged`, `UpdateCaret` | The screen has a fixed size and is drawn when it changes. |
| `BoxScrolling`, `FadeTransfer`, `GetSceneCommandStatus`, `ReadUucHeader`, `Scrolling`, `SerializeUserCondition`, `WriteUucHeader` | The program sends them to itself with places in its memory. |
| `SysSaveGame` | Its state in memory only serves the reset command of the original menu, which the player does not have. |

`CreateExternalProcess` writes the command to the log.

### Generation 3

[later/machine.rs](../../crates/crysirror-rugp/src/later/machine.rs), [later/system.rs](../../crates/crysirror-rugp/src/later/system.rs) and [later/more.rs](../../crates/crysirror-rugp/src/later/more.rs) handle:

`AccessGetValue`, `AccessWrite`, `AccessWriteBasic`, `AddLayerEffect`, `AddPostureMomentum`, `AddPostureMomentumEx`, `AddPostureMomentumEx2`, `AddQuickAnim`, `AddSelecter`, `AddSelecterPicture`, `AddSelecterUserDataFace`, `AddSeqFrameBasic`, `AllDisableSelecter`, `AllEnableSelecter`, `AllIgnoreSelecter`, `AskUserSelectEx`, `AttachDataToFade`, `AttachTextureAndScaleUV`, `AwakeBgmVolumeMuteByVoice`, `BecomeCompositionToCurrent`, `BeginChildThread`, `BeginSequenceBasic`, `BeginSequenceThread`, `BodyScroll`, `BoxScroll`, `CallbackScript2Params`, `CallbackScriptAnyParams`, `ChangeAllBoxVisibility`, `ChangeBoxStyleOthers`, `ChangeNumCtrlExData`, `ChangeSelecterStatus`, `ChangeSelecterStatusEx`, `ChangeSetting`, `ChangeSetting_SeenMsgSkip`, `CommandSetsData5`, `CreateExternalProcess`, `CreateRegularHexahedron`, `CreateVramSnapshot`, `CursorPos`, `DeleteChar`, `Disable`, `DispMessage`, `DispMessageEx`, `DispValueAsMessage`, `EmbedAlpherChannel`, `Enable`, `EnableSelecter`, `ExecChat051`, `ExecSelecterCommand`, `ExternalAppAccessGetValue`, `ExtraBoxStyleCmd`, `FinishWaitingTask`, `GetAsyncKeyState`, `GetCgRegisterByDatabase`, `GetNumberOfFonts`, `GetObjectStateValue`, `GetRandom`, `GetSeenMsgCommandsRecursive`, `GetSetsData`, `GetTickCount`, `GetUserSelectHistory`, `GetUserSelectValue`, `GetVarData`, `GlidSetPos`, `HighLevelRequestUuc`, `HighLevelRequestUuc2`, `HumanIn`, `HumanIn2`, `HumanIn3`, `HumanOut`, `InitUserSelectHistory`, `InputDisable`, `InputEnable`, `InsertChar`, `Invisible`, `LoadAccumlator`, `LoadImageArea`, `LoadThreadValue`, `MoveModel`, `NeedWritebackToGameDatabase`, `OperateAgesSound`, `OperateMessageBox`, `OperatePlatformDependence`, `OperateSoundEx`, `OperateSync2`, `OperateSync3`, `OperateTimerCounter2`, `OperateUucDevice`, `OutputExternalFileAsBmp`, `OwnerDrawSbm`, `ParseImageToComposition`, `ParseScreenTrigger`, `ParseScreenTrigger_AllHumanOut`, `PlayAgesStreamVideo`, `PlayDeviceStreamVideo`, `PlayDsVideo`, `PlayMedia`, `PlayTextStaffrollVideo`, `PlayVoice`, `PollGetKeyInfo`, `PrepareCompositionRect`, `QueueFace2Data`, `RefMapping`, `RegistrUAVMCallback`, `RemoveBodyLoop`, `RemoveFitImage`, `RemoveNoBodyLimit`, `RemoveSprite`, `RemoveStyleOthers`, `Set3DLinearMimeData`, `SetAgesObjectMotionable`, `SetAirDepth`, `SetBBInfoForQueue`, `SetBaseAltitude`, `SetBaseCompassPoint`, `SetBodyLoop`, `SetBodySize`, `SetBoxPos`, `SetBreathEffect`, `SetCharBreath`, `SetCharMouthAnimeSetting`, `SetColorData`, `SetCpsObProperty1`, `SetCpsObProperty4`, `SetCpsObPropertyEx4`, `SetDataCPostureMoment`, `SetExclusiveCamera`, `SetFitImage`, `SetFont`, `SetFontObj`, `SetFontSoftAttrib`, `SetLuminanceFog`, `SetMaterial`, `SetMsgOutputSpeed`, `SetMsgSeenFlag`, `SetMsgTextLayout`, `SetNoBodyLimit`, `SetRmtInfoForQueue`, `SetRmtInfoScaling`, `SetSelecterByDatabase`, `SetSelecterEx`, `SetShading`, `SetShootingEnviroment`, `SetShootingParam`, `SetSpecifyCmdLighting`, `SetSprite`, `SetString`, `SetStyleOthers`, `SetTexture`, `SetThreeVarData`, `SetUserSelectHistory`, `SetUucNavigateString`, `SetVarData`, `SetWaitingEventQueue2`, `SetWaitingEventQueue4`, `SetWallModel`, `SetWeather`, `SetWeatherRainSnow`, `SetWorldCamera`, `SetWorldCameraAsScreen`, `SetWorldPlayerHeight`, `SetWorldSXY`, `ShellExecute`, `StartFLE`, `StartLayerEffect`, `StopAllSequenceThread`, `StopAutoAnim`, `StopCategoryAll`, `StopMedia`, `StopXsFade`, `StoreFixedFrameImage`, `StoreFrameImage`, `SysLoadGame`, `SysSaveGame`, `TWFGauge_AddPostureMomentum`, `TWF_ChangeArmCount`, `TWF_ExclusiveCommand`, `TWF_ExclusiveCommand2`, `TWF_SelectArm`, `TWF_SetArm`, `TWF_SetGaugeSpeed`, `ToSerialRefText`, `Visible`, `VmmFinishByUser`, `WaitAnyEvent`, `rUGPCommand`, `rUGPSerifSetting`.

No object of the program takes these:

`AddImage`, `AnswerUserSelect`, `AskUserSelect`, `AskUserSelectObject`, `BeginLoadedrUGPProcess`, `BeginrUGPProcess`, `BltAgesCache`, `CacheGameDatabase`, `CloseSoftKeyboard`, `ConvertTo`, `CreateFromAObject`, `DeleteUucFile`, `EXCL_BeginBitmapParticle001`, `EXCL_BeginEffectKiminozoEtc`, `EXCL_KnDayDisp`, `EXCL_KnHumanIn`, `EXCL_KnHumanOut`, `EXCL_KnLE2dRain`, `EXCL_KnOpTrigger`, `EXCL_KnOpTrigger2`, `EXCL_KnStaffRoll`, `EXCL_KnStaffRollRv`, `EXCL_SetFloatDrawContentsTelop`, `EXCL_StaffRoll09ABImgEx`, `EXCL_StaffRoll09ASpecifyImg`, `ExtractToByUser`, `GetEntryCount`, `GetSceneCommandStatus`, `IUGCallback`, `ImageASyncFadeinout`, `InstallStatCommand`, `InstallUICommand`, `KeyDown`, `MenuCommand`, `Null`, `ObjectOwnAddImage`, `OpenSoftKeyboard`, `OperateRandom`, `OperateSound`, `OperateSync`, `OperateTimerCounter`, `OperateTimerCounterEx`, `PaintObject`, `RALoadDeck`, `RAMakeDeck`, `RASetString`, `RAStartMatch`, `ReadGalleryDBInt`, `ReciveExchangeMail`, `RemoveReferencedImage`, `SSTimeDynamicStart`, `SetCalendar`, `SetDrawRatioMime`, `SetPDMOVoiceBasePath`, `SetRefData`, `SetSsSyncData`, `SetWorldCameraChar`, `SndManWaveDone`, `SsMessage`, `StoreFitImage`, `WriteGalleryDBInt`.

The program takes these and does nothing:

`AddSimpleModel`, `AddSwingMomentum`, `ChangeBoxLink`, `ConvertFrom`, `CopyImage`, `CopyVram`, `DrawRect`, `DrawTextObj`, `DrawTextObj2`, `ExecVramAnimation`, `InitializeAllFlush`, `LoadImage`, `LoadVramAnimation`, `NewObjectByUser`, `SetAcsEarPositon`, `SetAcsEarVector`, `SetBasicRendering`, `SetCacheExtra`, `SetDrawRatioAsParseWnd`, `StopLayerEffect`, `TryBrowseAndLoadUuc`, `UpdateAllView`, `VramAgesImageIn`.

The program sends these to itself, with places in its memory:

`AddQueueDrawPin`, `Blt`, `BoxScrolling`, `DbgSetCaretOnEnterModal`, `GenericTimer`, `ICQ_BecomeCompositionToCurrent`, `Resize`, `SerializeUserCondition`, `StreamWaveFinished`.

These only change the speed or the window of the original:

`AgesRecalc`, `FrameBufferSizeChanged`, `OffAutoUpdate`, `ParseImageBuild`, `RemoveOffAutoUpdate`, `RvmmSettingChanged`, `SetFullScreen`, `SpecifyPrefetchCommand`, `UpdateCaret`, `VRChangeing`.

The values of these are kept and saved, but change nothing that is seen or heard:

`SetAcsBaseDistance`, `SetAcsRoomRefRatio`, `SetAcsRoomReflection`, `SetAcsRoomSize`, `SetAutoAgesToAcsBridge`, `SetLayerData2D`, `SetPcmPlaySync`, `SetPlayerSideFps`, `SetScrollBarState`, `SetSettingQuickLevel`, `SetTargetRect`, `SetTargetXY`, `SetTextLayout`, `SetTimeInterval`, `SetUucSaveSwitch`, `rUGPCustomize`.

Open or inferred:

- The effects of `SetMaterial`, `SetThreeVarData` 1, `SetWorldSXY`, `SetFont` 101, 102 and 2, `SetFontObj`, `rUGPSerifSetting` and the instrument pictures of `TWF_ExclusiveCommand` 34 are not shown.
- `TWF_ExclusiveCommand2` 1024 to 1026 need a class that the program does not have and do nothing there either.
- `OperateMessageBox` shows its text in the game instead of a dialog of the system.
- `WaitAnyEvent` returns the next event that was queued, or -1 at once.
- The size and strength of the breath (`SetBreathEffect`), the brightness of sides without a picture, the thirds of a frame without margins and the bar behind a chosen text are inferred.

## Rules of generation 3

- Figures and the place stand in a room. A picture is drawn earlier the larger its distance plus the number of `SetVarData` 100 is.
- Controls of a box are drawn earlier the larger their order (`ChangeNumCtrlExData` 100) is. A control that is made again with the same number and kind keeps its place, rectangle and flags.
- A control with flag `0x2000` stretches its picture to its second rectangle.
- `SetVarData` 10 to 40 of the message window describe the page of the texts that were read: 10 its box, 11 to 14 the area, 17 the mark of a line with a voice, 20 to 23 the scroll bar, 29 its width.
- Scripts 107, 260 and 261 of `RegistrUAVMCallback` are for a quick save, the page of read texts and the menu.
- `SetSpecifyCmdLighting` is known with colour operation 1, and guns without a camera of their own. Other values are reported.
- `CDcAgesModelQsT` meshes stand in the room with the figures. No script of the game shows one.

## Changes of the screen

[shape.rs](../../crates/crysirror-rugp/src/shape.rs) has those of generations 1 and 2, [later/fades.rs](../../crates/crysirror-rugp/src/later/fades.rs) those of generation 3. A kind that is not known shows the new screen after the same time and is reported.
