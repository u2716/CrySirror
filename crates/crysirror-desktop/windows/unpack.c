// SPDX-License-Identifier: MPL-2.0
#include "tools.h"

HWND unpack_window;
static HWND boxes[3], path, choose, start, status, progress, reveal;
static wchar_t folder[32768], output[32768];
enum { CLOSED = 1, SELECTION, START, CANCEL };
static int action, busy;

int cs_tool_message(const MSG *msg) {
  HWND w[2] = {unpack_window, debug_window};
  for (int i = 0; i < 2; i++) {
    if (w[i] && (msg->hwnd == w[i] || IsChild(w[i], msg->hwnd))) {
      MSG local = *msg;
      return IsDialogMessageW(w[i], &local);
    }
  }
  return 0;
}
static void choose_folder(HWND w) {
  HRESULT init = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
  IFileOpenDialog *dialog = NULL;
  if (SUCCEEDED(CoCreateInstance(&CLSID_FileOpenDialog, NULL, CLSCTX_INPROC_SERVER,
                                 &IID_IFileOpenDialog, (void **)&dialog))) {
    FILEOPENDIALOGOPTIONS flags = 0;
    IFileOpenDialog_GetOptions(dialog, &flags);
    IFileOpenDialog_SetOptions(dialog, flags | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM |
                                           FOS_PATHMUSTEXIST | FOS_DONTADDTORECENT);
    IShellItem *item = NULL;
    if (SUCCEEDED(SHCreateItemFromParsingName(folder, NULL, &IID_IShellItem, (void **)&item))) {
      IFileOpenDialog_SetFolder(dialog, item);
      IShellItem_Release(item);
    }
    if (SUCCEEDED(IFileOpenDialog_Show(dialog, w)) &&
        SUCCEEDED(IFileOpenDialog_GetResult(dialog, &item))) {
      PWSTR name = NULL;
      if (SUCCEEDED(IShellItem_GetDisplayName(item, SIGDN_FILESYSPATH, &name))) {
        if (wcslen(name) < ARRAYSIZE(folder)) {
          wcscpy(folder, name);
          SetWindowTextW(path, folder);
        }
        CoTaskMemFree(name);
      }
      IShellItem_Release(item);
    }
    IFileOpenDialog_Release(dialog);
  } else {
    MessageBoxW(w, L"The folder picker could not open.", L"CrySirror", MB_ICONERROR);
  }
  if (SUCCEEDED(init))
    CoUninitialize();
}
static LRESULT CALLBACK proc(HWND w, UINT msg, WPARAM wp, LPARAM lp) {
  switch (msg) {
  case WM_CLOSE:
    DestroyWindow(w);
    return 0;
  case WM_DESTROY:
    action = CLOSED;
    unpack_window = NULL;
    return 0;
  case WM_COMMAND:
    if (LOWORD(wp) == 10 && HIWORD(wp) == CBN_SELCHANGE)
      action = SELECTION;
    if (LOWORD(wp) == 13)
      choose_folder(w);
    if (LOWORD(wp) == 14 && IsWindowEnabled(start)) {
      action = busy ? CANCEL : START;
      EnableWindow(start, FALSE);
    }
    if (LOWORD(wp) == 15)
      ShellExecuteW(w, L"open", output, NULL, NULL, SW_SHOWNORMAL);
    return 0;
  }
  return DefWindowProcW(w, msg, wp, lp);
}
int cs_tool_unpack_show(const wchar_t *engine, const wchar_t *initial) {
  if (unpack_window) {
    present(unpack_window);
    return 1;
  }
  INITCOMMONCONTROLSEX controls = {sizeof controls, ICC_PROGRESS_CLASS};
  InitCommonControlsEx(&controls);
  HWND w = unpack_window =
      tool_create(L"CrySirror.Unpack", L"CrySirror — Unpack Game", proc, 516, 338);
  if (!w)
    return 0;
  action = busy = 0;
  label(w, L"Export game resources", 20, 20, 286);
  label(w, engine, 334, 20, 160);
  const wchar_t *names[] = {L"Source", L"Export", L"Format"};
  for (int i = 0; i < 3; i++) {
    label(w, names[i], 20, 56 + 37 * i, 90);
    boxes[i] = widget(w, L"COMBOBOX", L"", CBS_DROPDOWNLIST | WS_VSCROLL | WS_TABSTOP, 114,
                      52 + 37 * i, 380, 305, 10 + i);
    EnableWindow(boxes[i], FALSE);
  }
  SendMessageW(boxes[2], CB_ADDSTRING, 0, (LPARAM)L"Original files");
  SendMessageW(boxes[2], CB_ADDSTRING, 0, (LPARAM)L"Convert images to PNG");
  SendMessageW(boxes[2], CB_SETCURSEL, 0, 0);
  label(w, L"Save to", 20, 168, 85);
  folder[0] = 0;
  if (initial && *initial && wcslen(initial) < ARRAYSIZE(folder))
    wcscpy(folder, initial);
  else {
    PWSTR downloads = NULL;
    if (SUCCEEDED(SHGetKnownFolderPath(&FOLDERID_Downloads, 0, NULL, &downloads))) {
      if (wcslen(downloads) < ARRAYSIZE(folder))
        wcscpy(folder, downloads);
      CoTaskMemFree(downloads);
    }
  }
  path = label(w, folder, 114, 168, 276);
  choose = widget(w, L"BUTTON", L"Choose…", WS_TABSTOP, 400, 161, 94, 28, 13);
  progress = widget(w, PROGRESS_CLASSW, NULL, 0, 20, 208, 474, 12, 0);
  status = widget(w, L"STATIC", L"Indexing files…", SS_NOPREFIX, 20, 231, 474, 48, 0);
  reveal = widget(w, L"BUTTON", L"Open output folder", WS_TABSTOP, 20, 286, 155, 30, 15);
  ShowWindow(reveal, SW_HIDE);
  start = widget(w, L"BUTTON", L"Unpack", WS_TABSTOP, 384, 286, 110, 30, 14);
  EnableWindow(start, FALSE);
  present(w);
  return 1;
}
void cs_tool_unpack_clear(int box) { SendMessageW(boxes[box], CB_RESETCONTENT, 0, 0); }
void cs_tool_unpack_add(int box, const wchar_t *text) {
  SendMessageW(boxes[box], CB_ADDSTRING, 0, (LPARAM)text);
}
void cs_tool_unpack_select(int box, int i) { SendMessageW(boxes[box], CB_SETCURSEL, i, 0); }
int cs_tool_unpack_index(int box) { return (int)SendMessageW(boxes[box], CB_GETCURSEL, 0, 0); }
int cs_tool_unpack_poll(void) {
  int e = action;
  action = 0;
  return e;
}
const wchar_t *cs_tool_unpack_path(void) { return folder; }
void cs_tool_unpack_update(const wchar_t *text, int percent, int state, const wchar_t *dir) {
  if (!unpack_window)
    return;
  SetWindowTextW(status, text);
  SendMessageW(progress, PBM_SETPOS, percent, 0);
  if (state < 0)
    return; // Progress only. Keep cancellation latched.
  busy = state == 1;
  for (int i = 0; i < 3; i++)
    EnableWindow(boxes[i], state == 0);
  EnableWindow(choose, state == 0);
  SetWindowTextW(start, busy ? L"Cancel" : L"Unpack");
  EnableWindow(start, state != 2);
  output[0] = 0;
  if (dir && wcslen(dir) < ARRAYSIZE(output))
    wcscpy(output, dir);
  ShowWindow(reveal, output[0] ? SW_SHOW : SW_HIDE);
}
void cs_tool_unpack_close(void) {
  if (unpack_window)
    DestroyWindow(unpack_window);
}
