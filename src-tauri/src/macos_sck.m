// macOS 13+ system audio loopback capture via ScreenCaptureKit.
#import <Foundation/Foundation.h>
#import <AVFoundation/AVFoundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreMedia/CoreMedia.h>
#import <AudioToolbox/AudioToolbox.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>

typedef void (*enaga_sck_audio_cb)(const float *samples, size_t count, uint32_t sample_rate, void *userdata);
typedef void (*enaga_sck_stop_cb)(const char *err, void *userdata);

int enaga_sck_screen_access(void) {
    return CGPreflightScreenCaptureAccess() ? 1 : 0;
}

// Without microphone permission CoreAudio still "succeeds" but delivers digital silence, so ask first.
// Blocks until the user answers the system prompt; never call it on the main thread.
int enaga_mic_request_access(void) {
    @autoreleasepool {
        AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
        if (status == AVAuthorizationStatusAuthorized) return 1;
        if (status != AVAuthorizationStatusNotDetermined) return 0;
        __block BOOL ok = NO;
        dispatch_semaphore_t sem = dispatch_semaphore_create(0);
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL granted) {
            ok = granted;
            dispatch_semaphore_signal(sem);
        }];
        dispatch_semaphore_wait(sem, DISPATCH_TIME_FOREVER);
        return ok ? 1 : 0;
    }
}

@interface EnagaSckOutput : NSObject <SCStreamOutput, SCStreamDelegate>
@property (nonatomic, assign) enaga_sck_audio_cb onAudio;
@property (nonatomic, assign) enaga_sck_stop_cb onStop;
@property (nonatomic, assign) void *userdata;
@property (nonatomic, strong) SCStream *stream;
@property (nonatomic, strong) dispatch_queue_t audioQueue;
@property (nonatomic, assign) BOOL stopped;
@end

@implementation EnagaSckOutput

- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    if (self.stopped) return;
    self.stopped = YES;
    if (self.onStop) {
        const char *msg = error ? [[error localizedDescription] UTF8String] : "stream stopped";
        self.onStop(msg, self.userdata);
    }
}

- (void)stream:(SCStream *)stream
didOutputSampleBuffer:(CMSampleBufferRef)sampleBuffer
        ofType:(SCStreamOutputType)type {
    if (self.stopped || type != SCStreamOutputTypeAudio || !self.onAudio) return;
    if (!CMSampleBufferDataIsReady(sampleBuffer)) return;

    CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sampleBuffer);
    if (!fmt) return;
    const AudioStreamBasicDescription *asbd = CMAudioFormatDescriptionGetStreamBasicDescription(fmt);
    if (!asbd || asbd->mSampleRate <= 0) return;

    CMItemCount numFrames = CMSampleBufferGetNumSamples(sampleBuffer);
    if (numFrames <= 0) return;

    size_t ablSize = offsetof(AudioBufferList, mBuffers[0]) + sizeof(AudioBuffer) * MAX(1, asbd->mChannelsPerFrame);
    AudioBufferList *abl = (AudioBufferList *)malloc(ablSize);
    if (!abl) return;

    CMBlockBufferRef blockBuf = NULL;
    OSStatus status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sampleBuffer,
        NULL,
        abl,
        ablSize,
        NULL,
        NULL,
        kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
        &blockBuf
    );
    if (status != noErr) {
        free(abl);
        return;
    }

    BOOL isFloat = (asbd->mFormatFlags & kAudioFormatFlagIsFloat) != 0;
    BOOL isNonInterleaved = (asbd->mFormatFlags & kAudioFormatFlagIsNonInterleaved) != 0;
    UInt32 channels = MAX(1, asbd->mChannelsPerFrame);
    size_t frames = (size_t)numFrames;

    float *mono = (float *)calloc(frames, sizeof(float));
    if (mono) {
        if (isFloat && asbd->mBitsPerChannel == 32) {
            if (isNonInterleaved || abl->mNumberBuffers >= channels) {
                UInt32 bufs = MIN(channels, abl->mNumberBuffers);
                for (UInt32 c = 0; c < bufs; c++) {
                    const float *src = (const float *)abl->mBuffers[c].mData;
                    size_t avail = abl->mBuffers[c].mDataByteSize / sizeof(float);
                    size_t n = MIN(frames, avail);
                    if (src) {
                        for (size_t i = 0; i < n; i++) mono[i] += src[i] / (float)bufs;
                    }
                }
            } else if (abl->mNumberBuffers >= 1 && abl->mBuffers[0].mData) {
                const float *src = (const float *)abl->mBuffers[0].mData;
                size_t avail = abl->mBuffers[0].mDataByteSize / (sizeof(float) * channels);
                size_t n = MIN(frames, avail);
                for (size_t i = 0; i < n; i++) {
                    float sum = 0.0f;
                    for (UInt32 c = 0; c < channels; c++) sum += src[i * channels + c];
                    mono[i] = sum / (float)channels;
                }
            }
        } else if (!isFloat && asbd->mBitsPerChannel == 16) {
            if (isNonInterleaved || abl->mNumberBuffers >= channels) {
                UInt32 bufs = MIN(channels, abl->mNumberBuffers);
                for (UInt32 c = 0; c < bufs; c++) {
                    const int16_t *src = (const int16_t *)abl->mBuffers[c].mData;
                    size_t avail = abl->mBuffers[c].mDataByteSize / sizeof(int16_t);
                    size_t n = MIN(frames, avail);
                    if (src) {
                        for (size_t i = 0; i < n; i++) mono[i] += ((float)src[i] / 32768.0f) / (float)bufs;
                    }
                }
            } else if (abl->mNumberBuffers >= 1 && abl->mBuffers[0].mData) {
                const int16_t *src = (const int16_t *)abl->mBuffers[0].mData;
                size_t avail = abl->mBuffers[0].mDataByteSize / (sizeof(int16_t) * channels);
                size_t n = MIN(frames, avail);
                for (size_t i = 0; i < n; i++) {
                    float sum = 0.0f;
                    for (UInt32 c = 0; c < channels; c++) sum += (float)src[i * channels + c] / 32768.0f;
                    mono[i] = sum / (float)channels;
                }
            }
        }

        self.onAudio(mono, frames, (uint32_t)(asbd->mSampleRate + 0.5), self.userdata);
        free(mono);
    }

    if (blockBuf) CFRelease(blockBuf);
    free(abl);
}

@end

static void write_err(char *buf, size_t cap, NSString *msg) {
    if (!buf || cap == 0) return;
    const char *utf8 = msg ? [msg UTF8String] : "unknown error";
    snprintf(buf, cap, "%s", utf8 ? utf8 : "unknown error");
}

void *enaga_sck_start(
    enaga_sck_audio_cb on_audio,
    enaga_sck_stop_cb on_stop,
    void *userdata,
    char *err_buf,
    size_t err_cap
) {
    @autoreleasepool {
        if (@available(macOS 13.0, *)) {
            __block SCDisplay *primaryDisplay = nil;
            __block NSError *contentErr = nil;
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);

            [SCShareableContent getShareableContentExcludingDesktopWindows:NO
                                                       onScreenWindowsOnly:NO
                                                         completionHandler:^(SCShareableContent *content, NSError *error) {
                if (error) {
                    contentErr = error;
                } else if (content.displays.count > 0) {
                    primaryDisplay = content.displays.firstObject;
                }
                dispatch_semaphore_signal(sem);
            }];

            if (dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC)) != 0) {
                write_err(err_buf, err_cap, @"timeout acquiring shareable content");
                return NULL;
            }
            if (contentErr) {
                // ScreenCaptureKit error code -3801 = TCC permission declined
                if (contentErr.code == -3801) {
                    write_err(err_buf, err_cap, @"PERMISSION_DENIED");
                } else {
                    write_err(err_buf, err_cap, [contentErr localizedDescription]);
                }
                return NULL;
            }
            if (!primaryDisplay) {
                write_err(err_buf, err_cap, @"NO_DISPLAY");
                return NULL;
            }

            SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:primaryDisplay excludingWindows:@[]];
            SCStreamConfiguration *cfg = [[SCStreamConfiguration alloc] init];
            cfg.capturesAudio = YES;
            cfg.sampleRate = 48000;
            cfg.channelCount = 1;
            cfg.excludesCurrentProcessAudio = YES;
            // Minimize unused video pipeline overhead
            cfg.width = 2;
            cfg.height = 2;
            cfg.minimumFrameInterval = CMTimeMake(1, 1);

            EnagaSckOutput *out = [[EnagaSckOutput alloc] init];
            out.onAudio = on_audio;
            out.onStop = on_stop;
            out.userdata = userdata;
            out.stopped = NO;
            out.audioQueue = dispatch_queue_create("local.enaga.sck.audio", DISPATCH_QUEUE_SERIAL);

            SCStream *stream = [[SCStream alloc] initWithFilter:filter configuration:cfg delegate:out];
            out.stream = stream;

            NSError *addErr = nil;
            if (![stream addStreamOutput:out type:SCStreamOutputTypeAudio sampleHandlerQueue:out.audioQueue error:&addErr]) {
                write_err(err_buf, err_cap, addErr ? [addErr localizedDescription] : @"failed to add audio output");
                return NULL;
            }

            __block NSError *startErr = nil;
            dispatch_semaphore_t startSem = dispatch_semaphore_create(0);
            [stream startCaptureWithCompletionHandler:^(NSError *error) {
                startErr = error;
                dispatch_semaphore_signal(startSem);
            }];

            if (dispatch_semaphore_wait(startSem, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC)) != 0) {
                write_err(err_buf, err_cap, @"timeout starting ScreenCaptureKit stream");
                return NULL;
            }
            if (startErr) {
                if (startErr.code == -3801) {
                    write_err(err_buf, err_cap, @"PERMISSION_DENIED");
                } else {
                    write_err(err_buf, err_cap, [startErr localizedDescription]);
                }
                return NULL;
            }

            return (__bridge_retained void *)out;
        } else {
            write_err(err_buf, err_cap, @"UNSUPPORTED_MACOS");
            return NULL;
        }
    }
}

void enaga_sck_stop(void *handle) {
    if (!handle) return;
    @autoreleasepool {
        EnagaSckOutput *out = (__bridge_transfer EnagaSckOutput *)handle;
        out.stopped = YES;
        out.onAudio = NULL;
        out.onStop = NULL;
        SCStream *stream = out.stream;
        out.stream = nil;
        if (stream) {
            dispatch_semaphore_t sem = dispatch_semaphore_create(0);
            [stream stopCaptureWithCompletionHandler:^(NSError * _Nullable error) {
                (void)error;
                dispatch_semaphore_signal(sem);
            }];
            dispatch_semaphore_wait(sem, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC));
        }
    }
}
