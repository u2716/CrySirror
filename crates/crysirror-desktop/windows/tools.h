// SPDX-License-Identifier: MPL-2.0
#pragma once
#define UNICODE
#define _UNICODE
#define COBJMACROS
#include <windows.h>
#include <commctrl.h>
#include <shellapi.h>
#include <shlobj.h>
#include <stdio.h>
#include <stdint.h>
#include <stdbool.h>
#include <stdlib.h>

extern HWND unpack_window, debug_window;
static inline HWND tool_create(const wchar_t *name, const wchar_t *title, WNDPROC proc, int width,
                               int height) {
  WNDCLASSW wc = {0};
  wc.lpfnWndProc = proc;
  wc.hInstance = GetModuleHandleW(NULL);
  wc.lpszClassName = name;
  wc.hCursor = LoadCursorW(NULL, IDC_ARROW);
  wc.hbrBackground = (HBRUSH)(COLOR_BTNFACE + 1);
  if (!RegisterClassW(&wc) && GetLastError() != ERROR_CLASS_ALREADY_EXISTS)
    return NULL;
  DWORD style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
  RECT rect = {0, 0, width, height};
  AdjustWindowRectEx(&rect, style, FALSE, WS_EX_CONTROLPARENT);
  return CreateWindowExW(WS_EX_CONTROLPARENT, name, title, style, CW_USEDEFAULT, CW_USEDEFAULT,
                         rect.right - rect.left, rect.bottom - rect.top, NULL, NULL, wc.hInstance,
                         NULL);
}
static inline HWND widget(HWND w, const wchar_t *cls, const wchar_t *title, DWORD style, int x,
                          int y, int width, int height, int id) {
  HWND item = CreateWindowExW(0, cls, title, WS_CHILD | WS_VISIBLE | style, x, y, width, height, w,
                              (HMENU)(INT_PTR)id, GetModuleHandleW(NULL), NULL);
  SendMessageW(item, WM_SETFONT, (WPARAM)GetStockObject(DEFAULT_GUI_FONT), TRUE);
  return item;
}
static inline HWND label(HWND w, const wchar_t *title, int x, int y, int width) {
  return widget(w, L"STATIC", title, SS_NOPREFIX | SS_ENDELLIPSIS, x, y, width, 22, 0);
}
static inline void utf8(wchar_t *dst, int cap, const char *text) {
  if (!MultiByteToWideChar(CP_UTF8, 0, text, -1, dst, cap))
    dst[0] = 0;
}
static inline void present(HWND w) {
  ShowWindow(w, IsIconic(w) ? SW_RESTORE : SW_SHOW);
  SetForegroundWindow(w);
}
