// SPDX-License-Identifier: MPL-2.0
#include "tools.h"
#include <psapi.h>
#include <pdh.h>
#include <pdhmsg.h>

HWND debug_window;
static HWND sync_box, speed_box, resolution, values[4];
static bool immediate, vsync = true, changed;
static uint32_t speed = 4;
static unsigned frames, cw, ch, ww, wh;
static double history[4][60];
static ULONGLONG tick, cpu;
static HANDLE stop, sampler;
static volatile LONG gpu_tenths = -1;

// PDH can block when enumerating adapters. Only the sampler owns the query.
// Show the busiest GPU engine for this PID. Missing counters stay unavailable.
static DWORD WINAPI sample_gpu(LPVOID event) {
  PDH_HQUERY query = NULL;
  PDH_HCOUNTER counter = NULL;
  wchar_t prefix[48];
  swprintf(prefix, ARRAYSIZE(prefix), L"pid_%lu_", GetCurrentProcessId());
  if (PdhOpenQueryW(NULL, 0, &query) != ERROR_SUCCESS)
    return 0;
  if (PdhAddEnglishCounterW(query, L"\\GPU Engine(*)\\Utilization Percentage", 0, &counter) ==
      ERROR_SUCCESS) {
    PdhCollectQueryData(query);
    while (WaitForSingleObject(event, 1000) == WAIT_TIMEOUT) {
      DWORD bytes = 0, count = 0;
      LONG best = -1;
      if (PdhCollectQueryData(query) == ERROR_SUCCESS &&
          PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &bytes, &count, NULL) ==
              (PDH_STATUS)PDH_MORE_DATA &&
          bytes > 0 && bytes <= 16 * 1024 * 1024) {
        PDH_FMT_COUNTERVALUE_ITEM_W *rows = malloc(bytes);
        if (rows && PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &bytes, &count, rows) ==
                        ERROR_SUCCESS) {
          for (DWORD i = 0; i < count; i++) {
            PDH_FMT_COUNTERVALUE v = rows[i].FmtValue;
            if (!wcsncmp(rows[i].szName, prefix, wcslen(prefix)) &&
                (v.CStatus == PDH_CSTATUS_VALID_DATA || v.CStatus == PDH_CSTATUS_NEW_DATA) &&
                v.doubleValue >= 0 && v.doubleValue <= 100 && v.doubleValue * 10 > best)
              best = (LONG)(v.doubleValue * 10 + 0.5);
          }
        }
        free(rows);
      }
      InterlockedExchange(&gpu_tenths, best);
    }
  }
  PdhCloseQuery(query);
  return 0;
}
static ULONGLONG time64(FILETIME t) {
  return ((ULONGLONG)t.dwHighDateTime << 32) | t.dwLowDateTime;
}
static ULONGLONG process_cpu(void) {
  FILETIME a, b, k, u;
  return GetProcessTimes(GetCurrentProcess(), &a, &b, &k, &u) ? time64(k) + time64(u) : 0;
}
static void sample(void) {
  ULONGLONG now = GetTickCount64(), current = process_cpu();
  if (now <= tick)
    return;
  SYSTEM_INFO info;
  GetSystemInfo(&info);
  double elapsed = (double)(now - tick);
  PROCESS_MEMORY_COUNTERS mem = {0};
  double data[] = {frames * 1000.0 / elapsed,
                   current >= cpu && cpu
                       ? (double)(current - cpu) / (100.0 * elapsed * info.dwNumberOfProcessors)
                       : -1,
                   InterlockedCompareExchange(&gpu_tenths, 0, 0) / 10.0,
                   GetProcessMemoryInfo(GetCurrentProcess(), &mem, sizeof mem)
                       ? mem.WorkingSetSize / 1048576.0
                       : -1};
  const wchar_t *units[] = {L"fps", L"%", L"%", L"MiB"};
  wchar_t line[128];
  for (int i = 0; i < 4; i++) {
    memmove(history[i], history[i] + 1, 59 * sizeof(double));
    history[i][59] = data[i];
    if (data[i] < 0)
      wcscpy(line, L"Unavailable");
    else if (i == 0 && frames)
      swprintf(line, 128, L"%.1f fps · %.1f ms", data[i], elapsed / frames);
    else
      swprintf(line, 128, L"%.1f %ls", data[i], units[i]);
    SetWindowTextW(values[i], line);
  }
  swprintf(line, 128, L"Canvas %u × %u      Window %u × %u      Last 60 seconds", cw, ch, ww, wh);
  SetWindowTextW(resolution, line);
  tick = now;
  cpu = current;
  frames = 0;
  RECT plots = {208, 80, 496, 336};
  InvalidateRect(debug_window, &plots, FALSE);
}
static void graphs(HWND w) {
  PAINTSTRUCT ps;
  HDC dc = BeginPaint(w, &ps);
  COLORREF colors[] = {RGB(32, 111, 205), RGB(30, 143, 98), RGB(140, 74, 189), RGB(199, 107, 28)};
  for (int i = 0; i < 4; i++) {
    int top = 82 + i * 64;
    RECT rect = {212, top, 492, top + 48};
    FillRect(dc, &rect, GetSysColorBrush(COLOR_WINDOW));
    HPEN pen = CreatePen(PS_SOLID, 2, colors[i]);
    HGDIOBJ old = SelectObject(dc, pen);
    double maxValue = i == 0 ? 60 : 100;
    for (int j = 0; j < 60; j++)
      if (history[i][j] > maxValue)
        maxValue = history[i][j];
    bool drawing = false;
    for (int j = 0; j < 60; j++) {
      double v = history[i][j];
      if (v < 0) {
        drawing = false;
        continue;
      }
      int x = 214 + j * 275 / 59, y = top + 45 - (int)(v * 42 / maxValue);
      if (drawing)
        LineTo(dc, x, y);
      else
        MoveToEx(dc, x, y, NULL);
      drawing = true;
    }
    SelectObject(dc, old);
    DeleteObject(pen);
  }
  EndPaint(w, &ps);
}
static LRESULT CALLBACK proc(HWND w, UINT msg, WPARAM wp, LPARAM lp) {
  switch (msg) {
  case WM_TIMER:
    sample();
    return 0;
  case WM_PAINT:
    graphs(w);
    return 0;
  case WM_COMMAND:
    if (LOWORD(wp) == 23 && HIWORD(wp) == BN_CLICKED) {
      vsync = true;
      speed = 4;
      changed = true;
      SendMessageW(sync_box, BM_SETCHECK, BST_CHECKED, 0);
      SendMessageW(speed_box, CB_SETCURSEL, 2, 0);
    } else if (LOWORD(wp) == 21 && HIWORD(wp) == BN_CLICKED && immediate) {
      vsync = SendMessageW(sync_box, BM_GETCHECK, 0, 0) == BST_CHECKED;
      changed = true;
    } else if (LOWORD(wp) == 22 && HIWORD(wp) == CBN_SELCHANGE) {
      LRESULT n = SendMessageW(speed_box, CB_GETCURSEL, 0, 0);
      if (n >= 0 && n < 6) {
        speed = 1u << n;
        changed = true;
      }
    }
    return 0;
  case WM_DESTROY:
    KillTimer(w, 1);
    if (stop)
      SetEvent(stop);
    if (sampler) {
      WaitForSingleObject(sampler, INFINITE);
      CloseHandle(sampler);
      sampler = NULL;
    }
    if (stop) {
      CloseHandle(stop);
      stop = NULL;
    }
    debug_window = NULL;
    return 0;
  }
  return DefWindowProcW(w, msg, wp, lp);
}
bool cs_debug_configure(bool supported) {
  immediate = supported;
  vsync = true;
  changed = false;
  speed = 4;
  return vsync;
}
bool cs_debug_take_controls(bool *sync, uint32_t *quarters) {
  if (!changed)
    return false;
  *sync = vsync;
  *quarters = speed;
  changed = false;
  return true;
}
void cs_debug_presented(unsigned width, unsigned height, unsigned window_width,
                        unsigned window_height) {
  if (debug_window) {
    frames++;
    cw = width;
    ch = height;
    ww = window_width;
    wh = window_height;
  }
}
void cs_debug_show(const char *engine, const char *gpu, const char *backend, unsigned width,
                   unsigned height, unsigned window_width, unsigned window_height) {
  if (debug_window) {
    present(debug_window);
    return;
  }
  HWND w = debug_window = tool_create(L"CrySirror.Debug", L"CrySirror — Debug", proc, 516, 396);
  if (!w)
    return;
  wchar_t en[96], device[256], api[64], line[512];
  utf8(en, 96, engine);
  utf8(device, 256, gpu);
  utf8(api, 64, backend);
  swprintf(line, 512, L"%ls    ·    %ls    ·    %ls", en, device, api);
  label(w, line, 22, 17, 472);
  resolution = label(w, L"Sampling…", 22, 43, 472);
  const wchar_t *metrics[] = {L"Frame rate", L"CPU · process", L"GPU · busiest engine",
                              L"Working set"};
  for (int i = 0; i < 4; i++) {
    label(w, metrics[i], 22, 82 + 64 * i, 178);
    values[i] = label(w, L"—", 22, 104 + 64 * i, 180);
    for (int j = 0; j < 60; j++)
      history[i][j] = -1;
  }
  sync_box = widget(w, L"BUTTON", immediate ? L"VSync" : L"VSync (required)",
                    BS_AUTOCHECKBOX | WS_TABSTOP, 22, 347, 128, 26, 21);
  SendMessageW(sync_box, BM_SETCHECK, vsync ? BST_CHECKED : BST_UNCHECKED, 0);
  EnableWindow(sync_box, immediate);
  widget(w, L"BUTTON", L"Reset", WS_TABSTOP, 152, 345, 70, 29, 23);
  label(w, L"Game speed", 240, 352, 110);
  speed_box = widget(w, L"COMBOBOX", L"", CBS_DROPDOWNLIST | WS_TABSTOP, 352, 348, 140, 205, 22);
  const wchar_t *rates[] = {L"0.25×", L"0.5×", L"1×", L"2×", L"4×", L"8×"};
  for (int i = 0; i < 6; i++) {
    SendMessageW(speed_box, CB_ADDSTRING, 0, (LPARAM)rates[i]);
    if (speed == (1u << i))
      SendMessageW(speed_box, CB_SETCURSEL, i, 0);
  }
  cs_debug_presented(width, height, window_width, window_height);
  frames = 0;
  tick = GetTickCount64();
  cpu = process_cpu();
  InterlockedExchange(&gpu_tenths, -1);
  stop = CreateEventW(NULL, TRUE, FALSE, NULL);
  if (stop)
    sampler = CreateThread(NULL, 0, sample_gpu, stop, 0, NULL);
  SetTimer(w, 1, 1000, NULL);
  present(w);
}
void cs_debug_close(void) {
  if (debug_window)
    DestroyWindow(debug_window);
}
