// SPDX-License-Identifier: MPL-2.0
#import <AppKit/AppKit.h>

// The panel only handles presentation and requests. Worker messages are copied
// before entering the main queue and belong to exactly one open session.
typedef void (*CSUnpackControl)(const char *);
@interface CSUnpackPanel : NSObject <NSWindowDelegate>
@property uint64_t session;
@property CSUnpackControl control;
@property NSPanel *window;
@property NSPopUpButton *archive, *scope, *format;
@property NSButton *choose, *start, *reveal;
@property NSTextField *folder, *status, *hint, *info;
@property NSProgressIndicator *progress;
@property NSArray *packs;
@property NSString *preference, *directory, *output, *engine;
@property BOOL running;
@end
static CSUnpackPanel *current;

@implementation CSUnpackPanel
- (NSTextField *)label:(NSString *)text x:(CGFloat)x y:(CGFloat)y width:(CGFloat)width {
    NSTextField *v = [NSTextField labelWithString:text];
    v.frame = NSMakeRect(x,y,width,21);
    v.lineBreakMode = NSLineBreakByTruncatingMiddle;
    [self.window.contentView addSubview:v];
    return v;
}
- (NSPopUpButton *)menu:(NSString *)title at:(CGFloat)y action:(SEL)action {
    [self label:title x:24 y:y+2 width:98];
    NSPopUpButton *v = [[NSPopUpButton alloc] initWithFrame:NSMakeRect(122,y,374,27) pullsDown:NO];
    v.target = self;
    v.action = action;
    [self.window.contentView addSubview:v];
    return v;
}
- (NSButton *)button:(NSString *)label x:(CGFloat)x y:(CGFloat)y width:(CGFloat)w action:(SEL)selector {
    NSButton *v = [NSButton buttonWithTitle:label target:self action:selector];
    v.frame = NSMakeRect(x,y,w,32);
    [self.window.contentView addSubview:v];
    return v;
}
- (void)build {
    self.window = [[NSPanel alloc] initWithContentRect:NSMakeRect(0,0,520,390)
        styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskUtilityWindow
        backing:NSBackingStoreBuffered defer:NO];
    self.window.title = @"Unpack Game";
    self.window.releasedWhenClosed = NO;
    self.window.delegate = self;
    self.window.floatingPanel = YES;
    [self.window center];
    NSTextField *title = [self label:@"Export game resources" x:24 y:343 width:340];
    title.font = [NSFont systemFontOfSize:17 weight:NSFontWeightSemibold];
    NSTextField *badge = [self label:self.engine.uppercaseString x:337 y:342 width:155];
    badge.alignment = NSTextAlignmentRight;
    badge.textColor = NSColor.controlAccentColor;
    badge.font = [NSFont systemFontOfSize:12 weight:NSFontWeightSemibold];
    self.info = [self label:@"Reading game resources…" x:24 y:318 width:470];
    self.info.textColor = NSColor.secondaryLabelColor;
    self.archive = [self menu:@"Source" at:272 action:@selector(changeArchive:)];
    self.scope = [self menu:@"Export" at:233 action:@selector(summary:)];
    self.format = [self menu:@"Format" at:194 action:@selector(summary:)];
    [self.format addItemsWithTitles:@[@"Original files",@"Convert images to PNG"]];
    self.hint = [self label:@"" x:126 y:171 width:368];
    self.hint.font = [NSFont systemFontOfSize:11];
    self.hint.textColor = NSColor.secondaryLabelColor;
    [self label:@"Save to" x:24 y:132 width:100];
    self.folder = [self label:@"" x:126 y:132 width:266];
    self.choose = [self button:@"Choose…" x:395 y:128 width:102 action:@selector(chooseDirectory:)];
    self.progress = [[NSProgressIndicator alloc] initWithFrame:NSMakeRect(24,100,468,8)];
    self.progress.style = NSProgressIndicatorStyleBar;
    self.progress.indeterminate = YES;
    [self.window.contentView addSubview:self.progress];
    [self.progress startAnimation:nil];
    self.status = [self label:@"Indexing files…" x:24 y:70 width:470];
    self.status.font = [NSFont systemFontOfSize:12];
    self.reveal = [self button:@"Show in Finder" x:17 y:19 width:142 action:@selector(revealFolder:)];
    self.reveal.hidden = YES;
    self.start = [self button:@"Unpack" x:375 y:19 width:124 action:@selector(startOrCancel:)];
    self.start.keyEquivalent = @"\r";
    self.preference = [@"org.crysirror.unpack." stringByAppendingString:self.engine];
    NSDictionary *saved = [NSUserDefaults.standardUserDefaults dictionaryForKey:self.preference];
    NSString *downloads = NSSearchPathForDirectoriesInDomains(NSDownloadsDirectory,NSUserDomainMask,YES).firstObject;
    self.directory = saved[@"directory"] ?: downloads ?: NSHomeDirectory();
    self.folder.stringValue = self.directory.stringByAbbreviatingWithTildeInPath;
    self.folder.toolTip = self.directory;
    [self.format selectItemAtIndex:[saved[@"png"] boolValue] ? 1 : 0];
    [self setBusy:NO];
}
- (void)setBusy:(BOOL)busy {
    self.running = busy;
    BOOL enabled = !busy && self.packs.count > 0;
    self.archive.enabled = self.scope.enabled = self.format.enabled = self.choose.enabled = enabled;
    self.start.enabled = busy || enabled;
    self.start.title = busy ? @"Cancel" : @"Unpack";
    self.start.keyEquivalent = busy ? @"" : @"\r";
}
- (void)chooseDirectory:(id)sender {
    NSOpenPanel *picker = NSOpenPanel.openPanel;
    picker.canChooseFiles = NO;
    picker.canChooseDirectories = YES;
    picker.canCreateDirectories = YES;
    picker.directoryURL = [NSURL fileURLWithPath:self.directory isDirectory:YES];
    [picker beginSheetModalForWindow:self.window completionHandler:^(NSModalResponse response){
        if (response == NSModalResponseOK) {
            self.directory = picker.URL.path;
            self.folder.stringValue = self.directory.stringByAbbreviatingWithTildeInPath;
            self.folder.toolTip = self.directory;
        }
    }];
}
- (void)revealFolder:(id)sender {
    [NSWorkspace.sharedWorkspace openURL:[NSURL fileURLWithPath:self.output isDirectory:YES]];
}
- (void)summary:(id)sender {
    BOOL imageOnly = [self.scope.selectedItem.representedObject isEqual:@"images"];
    self.hint.stringValue = self.format.indexOfSelectedItem ?
        (imageOnly ? @"PNG files keep the original name before .png." : @"Other file types keep their original format.") :
        @"Each archive gets its own folder.";
    self.status.stringValue = @"A new subfolder will be created. Existing files are kept.";
    self.status.toolTip = nil;
    self.progress.doubleValue = 0;
}
- (void)changeArchive:(id)sender {
    NSString *selection = self.scope.selectedItem.representedObject;
    if (!sender) selection = [NSUserDefaults.standardUserDefaults dictionaryForKey:self.preference][@"scope"];
    [self.scope removeAllItems];
    NSMutableDictionary *counts = [NSMutableDictionary dictionary];
    NSInteger total = 0;
    NSString *filter = self.archive.selectedItem.representedObject;
    for (NSDictionary *pack in self.packs) {
        if (filter && ![filter isEqual:pack[@"name"]]) continue;
        total += [pack[@"count"] integerValue];
        for (NSString *key in pack[@"scopes"])
            counts[key] = @([counts[key] integerValue] + [pack[@"scopes"][key] integerValue]);
    }
    counts[@"all"] = @(total);
    NSMutableArray *order = [@[@"all",@"images",@"audio",@"video",@"scripts",@"other"] mutableCopy];
    for (NSString *key in [counts.allKeys sortedArrayUsingSelector:@selector(compare:)])
        if ([key hasPrefix:@"."]) [order addObject:key];
    BOOL divider = NO;
    for (NSString *key in order) {
        if (!counts[key]) continue;
        if ([key hasPrefix:@"."] && !divider) {
            [self.scope.menu addItem:NSMenuItem.separatorItem];
            divider = YES;
        }
        NSString *name = [key isEqual:@"all"] ? @"All files" : ([key hasPrefix:@"."] ? key : key.capitalizedString);
        [self.scope addItemWithTitle:[NSString stringWithFormat:@"%@   ·   %@",name,counts[key]]];
        self.scope.lastItem.representedObject = key;
        if ([selection isEqual:key]) [self.scope selectItem:self.scope.lastItem];
    }
    [self summary:nil];
}
- (void)startOrCancel:(id)sender {
    if (self.running) {
        self.control("");
        self.start.enabled = NO;
        self.status.stringValue = @"Cancelling…";
        return;
    }
    NSString *archive = self.archive.selectedItem.representedObject;
    NSString *scope = self.scope.selectedItem.representedObject;
    BOOL png = self.format.indexOfSelectedItem == 1;
    [NSUserDefaults.standardUserDefaults setObject:@{@"png":@(png),@"scope":scope,@"directory":self.directory,
        @"archive":archive ?: @""} forKey:self.preference];
    NSDateFormatter *stamp = [NSDateFormatter new];
    stamp.locale = [NSLocale localeWithLocaleIdentifier:@"en_US_POSIX"];
    stamp.dateFormat = @"yyyyMMdd-HHmmss-SSS";
    NSString *name = [NSString stringWithFormat:@"%@-%@", self.engine,[stamp stringFromDate:NSDate.date]];
    NSString *dest = [self.directory stringByAppendingPathComponent:name];
    NSDictionary *request = @{@"scope":scope,@"archive":archive ?: NSNull.null,
        @"output":dest,@"format":png ? @"png" : @"original"};
    NSData *json = [NSJSONSerialization dataWithJSONObject:request options:0 error:nil];
    self.output = dest;
    self.reveal.hidden = YES;
    self.status.stringValue = @"Starting export…";
    self.status.toolTip = dest;
    self.progress.doubleValue = 0;
    [self setBusy:YES];
    self.control([[NSString alloc] initWithData:json encoding:NSUTF8StringEncoding].UTF8String);
}
- (void)update:(NSDictionary *)data {
    [self.progress stopAnimation:nil];
    self.progress.indeterminate = NO;
    if (data[@"archives"]) {
        self.packs = data[@"archives"];
        NSString *saved = [NSUserDefaults.standardUserDefaults dictionaryForKey:self.preference][@"archive"];
        [self.archive addItemWithTitle:@"All sources"];
        NSInteger total = 0;
        for (NSDictionary *pack in self.packs) {
            [self.archive addItemWithTitle:pack[@"name"]];
            self.archive.lastItem.representedObject = pack[@"name"];
            if ([saved isEqual:pack[@"name"]]) [self.archive selectItem:self.archive.lastItem];
            total += [pack[@"count"] integerValue];
        }
        self.info.stringValue = [NSString stringWithFormat:@"%lu sources   ·   %ld files",
            (unsigned long)self.packs.count,(long)total];
        NSArray *warnings = data[@"warnings"];
        if (warnings.count) {
            self.info.stringValue = [self.info.stringValue stringByAppendingFormat:@"   ·   %lu skipped", (unsigned long)warnings.count];
            self.info.toolTip = [warnings componentsJoinedByString:@"\n"];
        }
        [self changeArchive:nil];
    } else if (data[@"done"]) {
        self.progress.maxValue = [data[@"total"] doubleValue];
        self.progress.doubleValue = [data[@"done"] doubleValue];
        self.status.stringValue = [NSString stringWithFormat:@"%@ / %@    %@",data[@"done"],data[@"total"],data[@"path"]];
        return;
    } else if (data[@"report"]) {
        NSDictionary *r = data[@"report"];
        self.status.stringValue = [NSString stringWithFormat:@"%@ exported   ·   %@ failed",r[@"written"],r[@"failed"]];
        self.status.toolTip = [r[@"first_error"] isKindOfClass:NSString.class] ? r[@"first_error"] : self.output;
        self.progress.doubleValue = self.progress.maxValue;
        self.reveal.hidden = NO;
    } else if (data[@"cancelled"]) {
        self.status.stringValue = @"Cancelled. Completed files were kept.";
        self.reveal.hidden = NO;
    } else if (data[@"error"]) {
        if (!self.packs) self.info.stringValue = @"No resources available";
        self.status.stringValue = data[@"error"];
        self.status.toolTip = data[@"error"];
    }
    [self setBusy:NO];
}
- (void)windowWillClose:(NSNotification *)notification {
    if (current == self) {
        self.control(NULL);
        current = nil;
    }
}
@end

void cs_unpack_show(uint64_t session, const char *engine, CSUnpackControl control) {
    if (!current) {
        current = [CSUnpackPanel new];
        current.engine = [NSString stringWithUTF8String:engine];
        current.session = session;
        current.control = control;
        [current build];
    }
    [current.window makeKeyAndOrderFront:nil];
}
void cs_unpack_update(uint64_t session, const char *message) {
    @autoreleasepool {
        NSData *copy = [NSData dataWithBytes:message length:strlen(message)];
        NSDictionary *data = [NSJSONSerialization JSONObjectWithData:copy options:0 error:nil];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (current.session == session) [current update:data];
        });
    }
}
void cs_unpack_close(void) {
    [current.window close];
}
