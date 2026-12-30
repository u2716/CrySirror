// SPDX-License-Identifier: MPL-2.0
// The system menu is separate from the guest's menu bar. A native menu
// selection can arrive inside a modal dispatch, so only enqueue it here.
#define UNICODE
#define _UNICODE
#include <windows.h>
#include <commctrl.h>
#include <shellapi.h>
#include <stdlib.h>
#include <string.h>

static const char *const commands[] = {
    "crysirror:open-saves", "crysirror:restart",  "crysirror:size-100",
    "crysirror:size-150",   "crysirror:size-200", "crysirror:screenshot",
    "crysirror:unpack",     "crysirror:debug",    "crysirror:settings"};
enum { FIRST = 0x7200, STEP = 16, SUBCLASS = 0x4353 };
typedef struct {
  HMENU popup;
  unsigned count;
  unsigned events[32];
} Host;

static LRESULT CALLBACK host_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR id,
                                  DWORD_PTR ref) {
  Host *host = (Host *)ref;
  if (msg == WM_SYSCOMMAND) {
    UINT cmd = (UINT)wp & 0xfff0;
    if (cmd >= FIRST && cmd < FIRST + STEP * ARRAYSIZE(commands)) {
      if (host->count < ARRAYSIZE(host->events))
        host->events[host->count++] = (cmd - FIRST) / STEP;
      return 0;
    }
  }
  if (msg == WM_NCDESTROY) {
    RemoveWindowSubclass(hwnd, host_proc, id);
    free(host); // The HWND owns the system menu and all attached submenus.
  }
  return DefSubclassProc(hwnd, msg, wp, lp);
}
static Host *lookup(HWND hwnd) {
  DWORD_PTR ref = 0;
  return GetWindowSubclass(hwnd, host_proc, SUBCLASS, &ref) ? (Host *)ref : NULL;
}
static BOOL group(HMENU parent, const wchar_t *name, const wchar_t *const *titles, UINT start,
                  UINT count) {
  HMENU menu = CreatePopupMenu();
  if (!menu)
    return FALSE;
  for (UINT i = 0; i < count; i++) {
    if (!AppendMenuW(menu, MF_STRING, FIRST + STEP * (start + i), titles[i])) {
      DestroyMenu(menu);
      return FALSE;
    }
  }
  if (AppendMenuW(parent, MF_POPUP, (UINT_PTR)menu, name))
    return TRUE;
  DestroyMenu(menu);
  return FALSE;
}
int cs_host_install(HWND hwnd) {
  if (lookup(hwnd))
    return 1;
  HMENU system = GetSystemMenu(hwnd, FALSE);
  if (!system)
    return 0;
  Host *host = calloc(1, sizeof(Host));
  if (!host)
    return 0;
  const wchar_t *game[] = {L"Open Save Folder", L"Restart…"};
  const wchar_t *display[] = {L"Window Size 1×", L"Window Size 1.5×", L"Window Size 2×",
                              L"Save Screenshot"};
  HMENU menu = host->popup = CreatePopupMenu();
  if (!menu || !group(menu, L"Game", game, 0, ARRAYSIZE(game)) ||
      !group(menu, L"Display", display, 2, ARRAYSIZE(display)) ||
      !AppendMenuW(menu, MF_SEPARATOR, 0, NULL) ||
      !AppendMenuW(menu, MF_STRING, FIRST + STEP * 6, L"Unpack Game…") ||
      !AppendMenuW(menu, MF_STRING, FIRST + STEP * 7, L"Debug…") ||
      !AppendMenuW(menu, MF_STRING, FIRST + STEP * 8, L"Settings…") ||
      !SetWindowSubclass(hwnd, host_proc, SUBCLASS, (DWORD_PTR)host))
    goto fail;
  int pos = GetMenuItemCount(system);
  for (int i = 0; i < pos; i++) {
    if (GetMenuItemID(system, i) == SC_CLOSE) {
      pos = i;
      if (i > 0 && (GetMenuState(system, i - 1, MF_BYPOSITION) & MF_SEPARATOR))
        pos--;
      break;
    }
  }
  if (InsertMenuW(system, pos, MF_BYPOSITION | MF_POPUP, (UINT_PTR)menu, L"CrySirror"))
    return 1;
  RemoveWindowSubclass(hwnd, host_proc, SUBCLASS);
fail:
  if (menu)
    DestroyMenu(menu);
  free(host);
  return 0;
}
const char *cs_host_poll(HWND hwnd) {
  Host *host = lookup(hwnd);
  if (!host || !host->count)
    return NULL;
  const char *result = commands[host->events[0]];
  memmove(host->events, host->events + 1, --host->count * sizeof(unsigned));
  return result;
}
void cs_host_remove(HWND hwnd) {
  Host *host = lookup(hwnd);
  if (!host || !RemoveWindowSubclass(hwnd, host_proc, SUBCLASS))
    return;
  HMENU system = GetSystemMenu(hwnd, FALSE);
  for (int i = 0; i < GetMenuItemCount(system); i++) {
    if (GetSubMenu(system, i) == host->popup) {
      DeleteMenu(system, i, MF_BYPOSITION);
      break;
    }
  }
  free(host);
}
int cs_host_restart(void) {
  return MessageBoxW(GetActiveWindow(), L"Restart the game? Unsaved progress will be lost.",
                     L"CrySirror", MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION) == IDYES;
}

int cs_host_reveal(const wchar_t *folder) {
  return (INT_PTR)ShellExecuteW(GetActiveWindow(), L"open", folder, NULL, NULL, SW_SHOWNORMAL) > 32;
}
