// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.
// ScreenCaptureKit lifecycle adapted from trycua/cua d7c182f4,
// libs/cua-driver/rust/crates/platform-macos/src/video_sckit.rs.
// Leveler changes: bounded worker lifecycle, staged publication, cancellation
// callbacks and media probing. The host must support older systems, so load
// ScreenCaptureKit only on demand.
#import <AVFoundation/AVFoundation.h>
#include <fcntl.h>
#include <sys/stat.h>
#import <CoreGraphics/CoreGraphics.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>

typedef struct {
    uint64_t duration_ms;
    uint32_t width;
    uint32_t height;
    double fps;
} LevelerMedia;

static const char *unsupported = "native recording unsupported: requires macOS 15+";

const char *leveler_record_available(void) {
    @autoreleasepool {
        if (@available(macOS 15.0, *)) {
            NSBundle *kit = [NSBundle bundleWithPath:@"/System/Library/Frameworks/ScreenCaptureKit.framework"];
            if (![kit load] || !NSClassFromString(@"SCRecordingOutput")) return unsupported;
            // CLI-only processes may never have contacted WindowServer.
            // SCContentFilter's window initializer assumes a live display
            // connection even for a desktop-independent window.
            uint32_t count = 0;
            if (CGGetActiveDisplayList(0, NULL, &count) != kCGErrorSuccess || count == 0)
                return "recording requires an active display";
            return CGPreflightScreenCaptureAccess() ? NULL : "screen recording permission required";
        }
        return unsupported;
    }
}

int32_t leveler_record_displays(uint32_t *ids, uint32_t capacity, uint32_t *count) {
    return CGGetActiveDisplayList(capacity, ids, count);
}

API_AVAILABLE(macos(15.0))
@interface LevelerCapture : NSObject <SCStreamDelegate, SCRecordingOutputDelegate>
@property(nonatomic, strong) SCStream *stream;
@property(nonatomic, strong) SCRecordingOutput *output;
@property(nonatomic, strong) NSURL *url;
@property(nonatomic, strong) dispatch_semaphore_t startup;
@property(nonatomic, strong) dispatch_semaphore_t completion;
@property(nonatomic) uint32_t target;
@property(nonatomic) uint32_t pid;
@property(atomic) BOOL started;
@property(atomic) BOOL streamFailed;
@property(atomic) BOOL outputFailed;
@property(atomic) BOOL ended;
@property(atomic) BOOL targetLost;
@end

@implementation LevelerCapture

- (void)recordingOutputDidStartRecording:(SCRecordingOutput *)output {
    self.started = YES;
    dispatch_semaphore_signal(self.startup);
}

- (void)recordingOutputDidFinishRecording:(SCRecordingOutput *)output {
    self.ended = YES;
    dispatch_semaphore_signal(self.completion);
}

- (void)recordingOutput:(SCRecordingOutput *)output didFailWithError:(NSError *)error {
    self.outputFailed = YES;
    dispatch_semaphore_signal(self.startup);
    dispatch_semaphore_signal(self.completion);
}

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    self.streamFailed = YES;
    dispatch_semaphore_signal(self.startup);
}

- (void)streamDidBecomeInactive:(SCStream *)stream {
    self.targetLost = YES;
}
@end

static dispatch_time_t afterSeconds(int seconds) {
    return dispatch_time(DISPATCH_TIME_NOW, seconds * (int64_t)NSEC_PER_SEC);
}

// The SCRecordingOutput delegate may be retained. Explicitly release both
// references at the end, even when the framework never calls the delegate.
API_AVAILABLE(macos(15.0))
static void releaseStream(LevelerCapture *session) {
    session.stream = nil;
    session.output = nil;
}

// No asynchronous block captures the borrowed context.
typedef bool (*StartGuard)(const void *context, bool checkDestination);

static bool awaitStart(dispatch_semaphore_t signal, unsigned seconds,
                       StartGuard guard, const void *context) {
    for (unsigned i = 0; i < seconds * 20 && guard(context, false); ++i) {
        if (!dispatch_semaphore_wait(signal, dispatch_time(DISPATCH_TIME_NOW, 50 * NSEC_PER_MSEC)))
            return true;
    }
    return false;
}

const char *leveler_record_start(uint32_t target, uint32_t pid, const char *path,
                                 StartGuard guard, const void *context, void **out) {
    @autoreleasepool {
        if (@available(macOS 15.0, *)) {
            dispatch_semaphore_t loaded = dispatch_semaphore_create(0);
            __block SCShareableContent *content;
            [NSClassFromString(@"SCShareableContent")
                getShareableContentExcludingDesktopWindows:NO onScreenWindowsOnly:NO
                completionHandler:^(SCShareableContent *result, NSError *error) {
                    content = error ? nil : result;
                    dispatch_semaphore_signal(loaded);
                }];
            if (!guard(context, false)) return "recording startup cancelled";
            if (!awaitStart(loaded, 8, guard, context) || !content)
                return "could not enumerate shareable recording targets";
            SCContentFilter *filter = nil;
            if (pid) {
                for (SCWindow *window in content.windows) {
                    if (window.windowID != target || window.owningApplication.processID != (pid_t)pid)
                        continue;
                    filter = [(SCContentFilter *)[NSClassFromString(@"SCContentFilter") alloc]
                        initWithDesktopIndependentWindow:window];
                    break;
                }
            } else {
                for (SCDisplay *display in content.displays) {
                    if (display.displayID != target) continue;
                    // The action worker owns the local accent. Leave its ordinary
                    // arrow and the system pointer in the display recording.
                    NSMutableArray<SCWindow *> *accents = [NSMutableArray array];
                    for (SCWindow *window in content.windows) {
                        if (![window.title isEqualToString:@"Leveler Cursor Accent"]) continue;
                        SCRunningApplication *owner = window.owningApplication;
                        if ([owner.bundleIdentifier isEqualToString:@"com.codeleveler.companion"] ||
                            [owner.applicationName isEqualToString:@"leveler-computer-use"]) {
                            [accents addObject:window];
                        }
                    }
                    filter = [(SCContentFilter *)[NSClassFromString(@"SCContentFilter") alloc]
                        initWithDisplay:display excludingWindows:accents];
                    break;
                }
            }
            if (!filter) return "recording target unavailable or owner changed";
            CGSize size = filter.contentRect.size;
            if (!(size.width > 0 && size.height > 0)) return "empty recording target";
            CGFloat scale = MIN(filter.pointPixelScale, MIN(3840.0 / size.width, 2160.0 / size.height));
            SCStreamConfiguration *config = [NSClassFromString(@"SCStreamConfiguration") new];
            config.width = MAX(2, (NSUInteger)(size.width * scale) & ~(NSUInteger)1);
            config.height = MAX(2, (NSUInteger)(size.height * scale) & ~(NSUInteger)1);
            config.minimumFrameInterval = CMTimeMake(1, 60);
            config.showsCursor = YES;
            config.capturesAudio = NO;
            config.captureMicrophone = NO;
            LevelerCapture *session = [LevelerCapture new];
            session.startup = dispatch_semaphore_create(0);
            session.completion = dispatch_semaphore_create(0);
            session.target = target;
            session.pid = pid;
            session.url = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil];
            SCRecordingOutputConfiguration *file = [NSClassFromString(@"SCRecordingOutputConfiguration") new];
            file.outputURL = session.url;
            file.videoCodecType = AVVideoCodecTypeH264;
            file.outputFileType = AVFileTypeMPEG4;
            session.stream = [(SCStream *)[NSClassFromString(@"SCStream") alloc]
                initWithFilter:filter configuration:config delegate:session];
            session.output = [(SCRecordingOutput *)[NSClassFromString(@"SCRecordingOutput") alloc]
                initWithConfiguration:file delegate:session];
            if (![session.stream addRecordingOutput:session.output error:NULL]) {
                releaseStream(session);
                return "could not attach native recording output";
            }
            if (!guard(context, true)) {
                releaseStream(session);
                return "recording startup cancelled or destination changed";
            }
            [session.stream startCaptureWithCompletionHandler:^(NSError *error) {
                if (error) {
                    session.streamFailed = YES;
                    dispatch_semaphore_signal(session.startup);
                }
            }];
            // Transfer ownership even on a post-dispatch failure. The worker
            // must stop the stream and wait for the output before cleanup.
            *out = (__bridge_retained void *)session;
            if (!awaitStart(session.startup, 10, guard, context) ||
                !session.started || session.streamFailed || session.outputFailed)
                return "native recording failed to start or timed out";
            return NULL;
        }
        return unsupported;
    }
}

const char *leveler_record_check(void *handle, uint64_t *duration_ms, uint64_t *bytes) {
    @autoreleasepool {
        if (@available(macOS 15.0, *)) {
            LevelerCapture *session = (__bridge LevelerCapture *)handle;
            double seconds = CMTimeGetSeconds(session.output.recordedDuration);
            if (isfinite(seconds) && seconds > 0) *duration_ms = (uint64_t)llround(seconds * 1000.0);
            *bytes = (uint64_t)MAX(0, session.output.recordedFileSize);
            if (session.targetLost) return "recording target disappeared";
            if (session.streamFailed || session.outputFailed || session.ended) return "recording interrupted";
            if (!CGPreflightScreenCaptureAccess()) return "recording permission revoked";
            if (!session.pid)
                return CGDisplayIsActive(session.target) ? NULL : "display disconnected";
            NSArray *list = CFBridgingRelease(CGWindowListCopyWindowInfo(
                kCGWindowListOptionIncludingWindow, session.target));
            for (NSDictionary *entry in list) {
                if ([entry[(__bridge NSString *)kCGWindowNumber] unsignedIntValue] == session.target &&
                    [entry[(__bridge NSString *)kCGWindowOwnerPID] unsignedIntValue] == session.pid)
                    return NULL;
            }
            return "recording window disappeared or changed owner";
        }
        return unsupported;
    }
}

// Probe the actual movie, not the requested stream settings. One decoded frame
// is a structural check, not a replacement for playback/target verification.
static BOOL probe(NSURL *url, LevelerMedia *media) {
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url options:nil];
    AVAssetTrack *video = [asset tracksWithMediaType:AVMediaTypeVideo].firstObject;
    double seconds = CMTimeGetSeconds(asset.duration);
    if (!video || [asset tracksWithMediaType:AVMediaTypeAudio].count ||
        !isfinite(seconds) || seconds <= 0 || !isfinite(video.nominalFrameRate) || video.nominalFrameRate <= 0) return NO;
    AVAssetImageGenerator *reader = [AVAssetImageGenerator assetImageGeneratorWithAsset:asset];
    CGImageRef frame = [reader copyCGImageAtTime:kCMTimeZero actualTime:NULL error:NULL];
    if (!frame) return NO;
    media->width = (uint32_t)CGImageGetWidth(frame);
    media->height = (uint32_t)CGImageGetHeight(frame);
    CGImageRelease(frame);
    media->duration_ms = (uint64_t)llround(seconds * 1000.0);
    media->fps = video.nominalFrameRate;
    return media->duration_ms > 0;
#pragma clang diagnostic pop
}

// File-reference URLs track a single inode. Ensure that it is the same
// inode that the Rust worker acquired relative to the private staging fd.
bool leveler_record_probe(int fd, LevelerMedia *media) {
    @autoreleasepool {
        char path[MAXPATHLEN];
        struct stat held, named;
        if (fcntl(fd, F_GETPATH, path) || fstat(fd, &held)) return false;
        NSURL *url = [[NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil]
            fileReferenceURL];
        if (!url || stat(url.fileSystemRepresentation, &named) ||
            held.st_dev != named.st_dev || held.st_ino != named.st_ino) return false;
        return probe(url, media);
    }
}

const char *leveler_record_finish(void *handle, bool *interrupted) {
    @autoreleasepool {
        if (@available(macOS 15.0, *)) {
            LevelerCapture *session = (__bridge_transfer LevelerCapture *)handle;
            [session.stream stopCaptureWithCompletionHandler:^(NSError *error) {
                // The stream may have already stopped after losing its target.
                // Only a recording-output callback can attest to closed bytes.
                if (error) session.streamFailed = YES;
            }];
            long timeout = dispatch_semaphore_wait(session.completion, afterSeconds(12));
            releaseStream(session);
            *interrupted = session.targetLost || session.streamFailed;
            if (timeout) return "recording finalization timeout";
            if (!session.ended || session.outputFailed) return "recording finalization failed";
            return NULL;
        }
        return unsupported;
    }
}
