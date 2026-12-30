// SPDX-License-Identifier: MPL-2.0
// AppKit owns the panel and the presentation counter on the event-loop thread.
// The sampler only reads system counters. It never holds a game or GPU handle.
#import <AppKit/AppKit.h>
#import <IOKit/IOKitLib.h>
#import <libproc.h>
#import <sys/resource.h>
#import <unistd.h>

enum { History = 60 };
typedef struct {
    double time, cpu, resident, gpu;
    int threads;
} Counters;

static double deviceLoad(NSString *adapter) {
    io_iterator_t services = IO_OBJECT_NULL;
    if (IOServiceGetMatchingServices(MACH_PORT_NULL, IOServiceMatching("IOAccelerator"), &services)
        != KERN_SUCCESS) return NAN;
    double value = NAN;
    unsigned matches = 0;
    io_service_t service;
    while ((service = IOIteratorNext(services))) {
        id model = CFBridgingRelease(IORegistryEntryCreateCFProperty(
            service, CFSTR("model"), kCFAllocatorDefault, 0));
        if ([model isKindOfClass:NSData.class])
            model = [[NSString alloc] initWithData:model encoding:NSUTF8StringEncoding];
        if ([model isKindOfClass:NSString.class] &&
            [[model stringByTrimmingCharactersInSet:NSCharacterSet.controlCharacterSet] isEqual:adapter]) {
            matches++;
            id stats = CFBridgingRelease(IORegistryEntryCreateCFProperty(
                service, CFSTR("PerformanceStatistics"), kCFAllocatorDefault, 0));
            id load = [stats isKindOfClass:NSDictionary.class] ? stats[@"Device Utilization %"] : nil;
            if ([load isKindOfClass:NSNumber.class] && [load doubleValue] >= 0 && [load doubleValue] <= 100)
                value = [load doubleValue];
        }
        IOObjectRelease(service);
    }
    IOObjectRelease(services);
    // Identically named adapters cannot be distinguished by this counter.
    return matches == 1 ? value : NAN;
}

static Counters sample(NSString *adapter) {
    Counters c = {NSProcessInfo.processInfo.systemUptime, NAN, NAN, NAN, 0};
    struct rusage usage;
    if (getrusage(RUSAGE_SELF, &usage) == 0) {
        c.cpu = usage.ru_utime.tv_sec + usage.ru_stime.tv_sec +
                (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) / 1e6;
    }
    struct proc_taskinfo task;
    if (proc_pidinfo(getpid(), PROC_PIDTASKINFO, 0, &task, sizeof(task)) == sizeof(task)) {
        c.resident = task.pti_resident_size / 1048576.0;
        c.threads = task.pti_threadnum;
    }
    c.gpu = deviceLoad(adapter);
    return c;
}

@interface CSDebugGraph : NSView {
    double points[History];
    NSUInteger count;
}
@property(nonatomic, strong) NSColor *ink;
@property(nonatomic) double minimumScale;
@property(nonatomic) BOOL grid;
- (void)append:(double)value gaps:(NSUInteger)gaps;
@end

@implementation CSDebugGraph
- (void)append:(double)value gaps:(NSUInteger)gaps {
    NSUInteger shift = MIN(History, gaps + 1);
    memmove(points, points + shift, (History - shift) * sizeof(double));
    for (NSUInteger i = History - shift; i < History - 1; i++) points[i] = NAN;
    points[History - 1] = value;
    count = MIN(History, count + shift);
    self.needsDisplay = YES;
}

- (void)drawRect:(NSRect)dirty {
    CGFloat width = NSWidth(self.bounds), height = NSHeight(self.bounds);
    if (_grid) {
        [NSColor.separatorColor setFill];
        for (int i = 0; i <= 3; i++)
            NSRectFillUsingOperation(NSMakeRect(0, round((height - 1) * i / 3), width, 0.5),
                                     NSCompositingOperationSourceOver);
    }
    double scale = _minimumScale;
    for (NSUInteger i = History - count; i < History; i++)
        if (isfinite(points[i])) scale = MAX(scale, points[i] * 1.12);
    if (scale <= 0) return;
    CGFloat dx = width / (History - 1);
    for (NSUInteger i = History - count; i < History;) {
        if (!isfinite(points[i])) { i++; continue; }
        NSUInteger start = i;
        NSBezierPath *line = [NSBezierPath bezierPath];
        do {
            NSPoint p = NSMakePoint(i * dx, 1 + (height - 2) * points[i] / scale);
            if (i == start) [line moveToPoint:p];
            else [line lineToPoint:p];
            i++;
        } while (i < History && isfinite(points[i]));
        [_ink setStroke];
        line.lineWidth = 1.5;
        line.lineJoinStyle = NSLineJoinStyleRound;
        [line stroke];
        if (i == start + 1) {
            NSPoint p = line.currentPoint;
            [_ink setFill];
            [[NSBezierPath bezierPathWithOvalInRect:NSMakeRect(p.x - 2, p.y - 2, 4, 4)] fill];
        } else {
            [line lineToPoint:NSMakePoint((i - 1) * dx, 0)];
            [line lineToPoint:NSMakePoint(start * dx, 0)];
            [[_ink colorWithAlphaComponent:0.12] setFill];
            [line fill];
        }
    }
}
@end

// Main-thread mailbox, independent of the panel's lifetime. Drain only between
// redraws, when the renderer has no outstanding swapchain image.
static bool vsync = true, canDisableVsync, controlsChanged;
static uint32_t speedQuarters = 4;

@interface CSDebugView : NSView <NSWindowDelegate> {
    CSDebugGraph *fpsGraph, *cpuGraph, *gpuGraph, *memoryGraph;
    NSTextField *fps, *frameTime, *cpu, *gpu, *memory, *resolution, *process;
    NSTimer *timer;
    NSString *adapter;
    BOOL sampling;
    uint64_t frames;
    double lastTime;
    Counters previous;
    NSSwitch *syncSwitch;
    NSSegmentedControl *speed;
    NSTextField *syncState, *refreshRate;
}
@property(nonatomic, strong) NSButton *resetButton;
- (void)syncControls;
@property(nonatomic) NSSize canvas, surface;
- (void)tick;
- (void)present;
@end

static NSPanel *panel;
static CSDebugView *monitor;

@implementation CSDebugView
- (BOOL)isFlipped { return YES; }

- (NSTextField *)label:(NSString *)text rect:(NSRect)rect size:(CGFloat)size {
    NSTextField *field = [NSTextField labelWithString:text];
    field.frame = rect;
    field.lineBreakMode = NSLineBreakByTruncatingTail;
    field.textColor = size < 13 ? NSColor.secondaryLabelColor : NSColor.labelColor;
    field.font = [NSFont systemFontOfSize:size weight:size >= 13 ? NSFontWeightSemibold : NSFontWeightRegular];
    [self addSubview:field];
    return field;
}

- (NSTextField *)number:(NSRect)rect size:(CGFloat)size {
    NSTextField *field = [self label:@"—" rect:rect size:size];
    field.font = [NSFont monospacedDigitSystemFontOfSize:size weight:NSFontWeightMedium];
    field.alignment = NSTextAlignmentRight;
    return field;
}

- (CSDebugGraph *)graph:(NSRect)rect ink:(NSColor *)color scale:(double)scale {
    CSDebugGraph *graph = [[CSDebugGraph alloc] initWithFrame:rect];
    graph.ink = color;
    graph.minimumScale = scale;
    [self addSubview:graph];
    return graph;
}

- (void)drawRect:(NSRect)dirty {
    [NSColor.windowBackgroundColor setFill];
    NSRectFill(dirty);
    [NSColor.separatorColor setFill];
    for (int i = 0; i <= 3; i++)
        NSRectFillUsingOperation(NSMakeRect(20, 175 + 54 * i, 376, 0.5), NSCompositingOperationSourceOver);
    NSRectFillUsingOperation(NSMakeRect(20, 431, 376, 0.5), NSCompositingOperationSourceOver);
    // The non-key panel leaves keyboard focus in the game. AppKit gives
    // both switch positions a neutral translucent track in that state.
    if (syncSwitch.state == NSControlStateValueOn && syncSwitch.enabled) {
        NSRect track = syncSwitch.frame;
        CGFloat radius = NSHeight(track) / 2;
        [NSColor.systemBlueColor setFill];
        [[NSBezierPath bezierPathWithRoundedRect:track xRadius:radius yRadius:radius] fill];
    }
}

- (void)syncControls {
    syncSwitch.enabled = canDisableVsync;
    syncSwitch.state = vsync ? NSControlStateValueOn : NSControlStateValueOff;
    [self setNeedsDisplayInRect:syncSwitch.frame];
    syncSwitch.toolTip = canDisableVsync ? @"Synchronize presentation with the display"
        : @"This display backend requires VSync";
    syncState.stringValue = vsync ? @"On" : @"Off";
    for (NSInteger i = 0; i < speed.segmentCount; i++)
        if ((1u << i) == speedQuarters) speed.selectedSegment = i;
    _resetButton.enabled = !vsync || speedQuarters != 4;
}

- (void)changeControl:(NSControl *)sender {
    if (sender == _resetButton) {
        vsync = true;
        speedQuarters = 4;
    } else if (sender == syncSwitch) {
        vsync = !canDisableVsync || syncSwitch.state == NSControlStateValueOn;
    } else if (sender == speed && speed.selectedSegment >= 0) {
        speedQuarters = 1u << speed.selectedSegment;
    }
    controlsChanged = true;
    [self syncControls];
}

- (instancetype)initWithEngine:(NSString *)engine gpu:(NSString *)name backend:(NSString *)backend {
    if (!(self = [super initWithFrame:NSMakeRect(0, 0, 416, 534)])) return nil;
    adapter = [name copy];
    NSColor *teal = [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *appearance) {
        NSAppearanceName style = [appearance bestMatchFromAppearancesWithNames:
            @[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]];
        return [style isEqual:NSAppearanceNameDarkAqua]
            ? [NSColor colorWithSRGBRed:0.35 green:0.84 blue:0.76 alpha:1]
            : [NSColor colorWithSRGBRed:0.02 green:0.50 blue:0.46 alpha:1];
    }];
    [self label:@"●  Live" rect:NSMakeRect(20, 15, 90, 18) size:12].textColor = teal;
    [self label:@"Last 60 seconds" rect:NSMakeRect(210, 15, 186, 18) size:12].alignment = NSTextAlignmentRight;
    fps = [self number:NSMakeRect(20, 34, 122, 42) size:33];
    fps.alignment = NSTextAlignmentLeft;
    [self label:@"FPS" rect:NSMakeRect(128, 53, 44, 19) size:13];
    frameTime = [self number:NSMakeRect(172, 49, 154, 25) size:17];
    [self label:@"avg frame" rect:NSMakeRect(329, 53, 67, 18) size:12].alignment = NSTextAlignmentRight;
    fpsGraph = [self graph:NSMakeRect(20, 85, 376, 74) ink:teal scale:60];
    fpsGraph.grid = YES;

    NSArray *titles = @[@"CPU", @"GPU", @"Memory"];
    NSArray *details = @[@"100% per core", @"Device total", @"Resident"];
    for (int i = 0; i < 3; i++) {
        CGFloat y = 175 + 54 * i;
        [self label:titles[i] rect:NSMakeRect(20, y + 9, 120, 18) size:13];
        [self label:details[i] rect:NSMakeRect(20, y + 28, 120, 16) size:11];
    }
    cpuGraph = [self graph:NSMakeRect(151, 188, 125, 27) ink:NSColor.systemBlueColor scale:100];
    gpuGraph = [self graph:NSMakeRect(151, 242, 125, 27) ink:NSColor.systemPurpleColor scale:100];
    memoryGraph = [self graph:NSMakeRect(151, 296, 125, 27) ink:NSColor.systemOrangeColor scale:1];
    cpu = [self number:NSMakeRect(280, 191, 116, 24) size:16];
    gpu = [self number:NSMakeRect(280, 245, 116, 24) size:16];
    memory = [self number:NSMakeRect(280, 299, 116, 24) size:16];
    [self label:@"VSync" rect:NSMakeRect(20, 353, 48, 20) size:13];
    refreshRate = [self label:@"" rect:NSMakeRect(73, 355, 180, 17) size:11];
    syncSwitch = [NSSwitch new];
    syncSwitch.target = self;
    syncSwitch.action = @selector(changeControl:);
    [syncSwitch setAccessibilityLabel:@"VSync"];
    [syncSwitch sizeToFit];
    [syncSwitch setFrameOrigin:NSMakePoint(396 - NSWidth(syncSwitch.frame), 362 - NSHeight(syncSwitch.frame)/2)];
    [self addSubview:syncSwitch];
    syncState = [self label:@"" rect:NSMakeRect(NSMinX(syncSwitch.frame) - 56, 354, 47, 18) size:12];
    syncState.alignment = NSTextAlignmentRight;
    [self label:@"Game speed" rect:NSMakeRect(20, 393, 96, 20) size:13];
    speed = [NSSegmentedControl segmentedControlWithLabels:@[@"0.25×", @"0.5×", @"1×", @"2×", @"4×", @"8×"]
        trackingMode:NSSegmentSwitchTrackingSelectOne target:self action:@selector(changeControl:)];
    speed.segmentStyle = NSSegmentStyleRounded;
    speed.font = [NSFont systemFontOfSize:12];
    [speed setAccessibilityLabel:@"Game speed"];
    speed.frame = NSMakeRect(120, 387, 278, 30);
    [self addSubview:speed];
    _resetButton = [NSButton buttonWithTitle:@"↺ Reset" target:self action:@selector(changeControl:)];
    _resetButton.bordered = NO;
    _resetButton.font = [NSFont systemFontOfSize:12];
    _resetButton.contentTintColor = NSColor.controlAccentColor;
    _resetButton.toolTip = @"Restore VSync and normal game speed";
    _resetButton.frame = NSMakeRect(0, 0, 72, 24);
    [self syncControls];
    [self label:@"Engine" rect:NSMakeRect(20, 443, 184, 16) size:11];
    [self label:@"GPU & backend" rect:NSMakeRect(215, 443, 181, 16) size:11];
    [self label:@"Canvas → Window" rect:NSMakeRect(20, 484, 184, 16) size:11];
    [self label:@"Process" rect:NSMakeRect(215, 484, 181, 16) size:11];
    NSString *device = [NSString stringWithFormat:@"%@ · %@", name, backend];
    NSArray *labels = @[
        [self label:engine rect:NSMakeRect(20, 459, 184, 18) size:12],
        [self label:device rect:NSMakeRect(215, 459, 181, 18) size:12],
        resolution = [self label:@"" rect:NSMakeRect(20, 500, 192, 18) size:12],
        process = [self label:@"" rect:NSMakeRect(215, 500, 181, 18) size:12],
    ];
    for (NSTextField *field in labels) {
        field.textColor = NSColor.labelColor;
        field.toolTip = field.stringValue;
    }
    lastTime = NSProcessInfo.processInfo.systemUptime;
    __weak CSDebugView *weakSelf = self;
    timer = [NSTimer timerWithTimeInterval:1 repeats:YES block:^(NSTimer *__unused t) { [weakSelf tick]; }];
    [NSRunLoop.mainRunLoop addTimer:timer forMode:NSRunLoopCommonModes];
    return self;
}

- (void)present { frames++; }

- (void)apply:(Counters)c {
    sampling = NO;
    NSUInteger gaps = previous.time ? MIN(History, MAX(0L, lround(c.time - previous.time) - 1)) : 0;
    if (previous.time && c.time > previous.time) {
        double load = (c.cpu - previous.cpu) * 100 / (c.time - previous.time);
        cpu.stringValue = isfinite(load) ? [NSString stringWithFormat:@"%.1f%%", load] : @"—";
        [cpuGraph append:load gaps:gaps];
    }
    previous = c;
    gpu.stringValue = isfinite(c.gpu) ? [NSString stringWithFormat:@"%.0f%%", c.gpu] : @"N/A";
    gpu.toolTip = isfinite(c.gpu) ? @"All applications on this GPU" : @"No utilization counter for this GPU";
    [gpuGraph append:c.gpu gaps:gaps];
    memory.stringValue = !isfinite(c.resident) ? @"—" : c.resident < 1024
        ? [NSString stringWithFormat:@"%.0f MiB", c.resident]
        : [NSString stringWithFormat:@"%.2f GiB", c.resident / 1024];
    [memoryGraph append:c.resident gaps:gaps];
    process.stringValue = c.threads > 0 ? [NSString stringWithFormat:@"PID %d · %d threads", getpid(), c.threads]
                                        : [NSString stringWithFormat:@"PID %d", getpid()];
}

- (void)tick {
    if (@available(macOS 12.0, *)) {
        NSInteger hz = (NSApp.mainWindow.screen ?: NSScreen.mainScreen).maximumFramesPerSecond;
        refreshRate.stringValue = hz > 0 ? [NSString stringWithFormat:@"Up to %ld Hz", (long)hz] : @"";
    }
    double now = NSProcessInfo.processInfo.systemUptime;
    double elapsed = now - lastTime;
    if (elapsed >= 0.5) {
        double rate = frames / elapsed;
        fps.stringValue = [NSString stringWithFormat:@"%.1f", rate];
        frameTime.stringValue = frames ? [NSString stringWithFormat:@"%.2f ms", 1000 / rate] : @"—";
        [fpsGraph append:rate gaps:MIN(History, MAX(0L, lround(elapsed) - 1))];
        frames = 0;
        lastTime = now;
    }
    resolution.stringValue = [NSString stringWithFormat:@"%.0f × %.0f → %.0f × %.0f",
        _canvas.width, _canvas.height, _surface.width, _surface.height];
    resolution.toolTip = resolution.stringValue;
    if (sampling) return;
    sampling = YES;
    __weak CSDebugView *weakSelf = self;
    NSString *name = adapter;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
        Counters c = sample(name);
        dispatch_async(dispatch_get_main_queue(), ^{ [weakSelf apply:c]; });
    });
}

- (void)windowWillClose:(NSNotification *)notification {
    [timer invalidate];
    monitor = nil;
    panel = nil;
}
@end

void cs_debug_show(const char *engine, const char *gpu, const char *backend,
                   uint32_t w, uint32_t h, uint32_t ww, uint32_t wh) {
    if (!panel) {
        monitor = [[CSDebugView alloc] initWithEngine:@(engine) gpu:@(gpu) backend:@(backend)];
        monitor.canvas = NSMakeSize(w, h);
        monitor.surface = NSMakeSize(ww, wh);
        panel = [[NSPanel alloc] initWithContentRect:monitor.bounds
            styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                      NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskNonactivatingPanel
            backing:NSBackingStoreBuffered defer:NO];
        panel.releasedWhenClosed = NO;
        panel.title = @"CrySirror Debug";
        panel.floatingPanel = YES;
        panel.becomesKeyOnlyIfNeeded = YES;
        panel.collectionBehavior = NSWindowCollectionBehaviorFullScreenAuxiliary;
        panel.contentView = monitor;
        panel.delegate = monitor;
        NSTitlebarAccessoryViewController *accessory = [NSTitlebarAccessoryViewController new];
        accessory.layoutAttribute = NSLayoutAttributeRight;
        accessory.view = monitor.resetButton;
        [panel addTitlebarAccessoryViewController:accessory];
        [panel center];
        [panel setFrameAutosaveName:@"CrySirrorDebug"];
        [monitor tick];
    }
    if (panel.miniaturized) [panel deminiaturize:nil];
    [panel orderFront:nil];
}

void cs_debug_presented(uint32_t w, uint32_t h, uint32_t ww, uint32_t wh) {
    if (!monitor) return;
    [monitor present];
    monitor.canvas = NSMakeSize(w, h);
    monitor.surface = NSMakeSize(ww, wh);
}

bool cs_debug_configure(bool immediate) {
    canDisableVsync = immediate;
    if (!immediate) vsync = true;
    [monitor syncControls];
    return vsync;
}

bool cs_debug_take_controls(bool *sync, uint32_t *quarters) {
    if (!controlsChanged) return false;
    *sync = vsync;
    *quarters = speedQuarters;
    controlsChanged = false;
    return true;
}

void cs_debug_close(void) {
    [panel close];
    vsync = true;
    speedQuarters = 4;
    controlsChanged = canDisableVsync = false;
}
