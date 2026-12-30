// SPDX-License-Identifier: GPL-3.0-or-later
// Self-contained async Apple Neural Engine coordinator for AMD Redstone in Hayt.
// Drives redstone-turn.h (RT_ACT0 -> RT_NET1 -> RT_ACT1 -> RT_NET2 -> RT_ACT2)
// on a dedicated Metal command queue (hayt.neural) and real-time worker thread
// (rs_deadline(3, 10)). Included only when HAYT_REDSTONE_NEURAL != 0 is active.
#pragma once
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#include "redstone.h"
#include "redstone-deadline.h"
#include "redstone-turn.h"
#include <dispatch/dispatch.h>
#include <mach/mach_time.h>
#include <os/lock.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

@interface HaytNeuralJob : NSObject { @public
    struct rt_job job;
    struct redstone_ahead *way;
    id<MTLCommandBuffer> acts[2];
    id<MTLFence> fence;
    id<MTLSharedEvent> done_event;
    uint64_t event_base;
    uint64_t sent_ns[3];
    double sent_media[3];
    double from[3], to[3];
    _Atomic int back[3];
    _Atomic int parts;
    void (^on_complete)(int shown, id<MTLCommandBuffer> act2);
}
@end
@implementation HaytNeuralJob
@end

static struct rt hayt_fn_turn = RT_INIT;
static os_unfair_lock hayt_fn_lock = OS_UNFAIR_LOCK_INIT;
static __strong HaytNeuralJob *hayt_fn_next = nil;
static dispatch_semaphore_t hayt_fn_sem = nil;
static id<MTLCommandQueue> hayt_fn_queue = nil;
static id<MTLSharedEvent> hayt_fn_event = nil;
static uint64_t hayt_fn_event_val = 0;
static _Atomic int hayt_fn_lost = 0;
static int hayt_fn_thread_state = 0;

static double hayt_fn_now(void)
{
    return (double)clock_gettime_nsec_np(CLOCK_UPTIME_RAW) * 1e-9;
}

static void hayt_fn_log(const char *line)
{
    if (line && line[0]) fprintf(stderr, "hayt_metal: %s\n", line);
}

static void hayt_fn_finish_part(HaytNeuralJob *a)
{
    if (atomic_fetch_sub(&a->parts, 1) > 1) return;
    double act[3] = { 0, 0, 0 };
    for (int i = 0; i < 3; i++) act[i] = a->to[i] > a->from[i] ? a->to[i] - a->from[i] : 0;
    double act1_wait = (a->from[1] > 0 && a->sent_media[1] > 0 && a->from[1] > a->sent_media[1])
        ? (a->from[1] - a->sent_media[1]) : 0.0;
    char line[900] = "";
    rt_told_wait(&hayt_fn_turn, &a->job, a->from[0], act, act1_wait, hayt_fn_now(), line, sizeof line);
    hayt_fn_log(line);
    a->on_complete = nil;
}

static void hayt_fn_on_back(HaytNeuralJob *a, int act, id<MTLCommandBuffer> done)
{
    int well = done.status == MTLCommandBufferStatusCompleted;
    a->from[act] = done.GPUStartTime;
    a->to[act] = done.GPUEndTime;
    if (!well && act > 0) {
        atomic_store(&hayt_fn_lost, 1);
        fprintf(stderr, "hayt_metal: ANE act %d failed: %s\n",
                act + 1, done.error.localizedDescription.UTF8String ?: "?");
    }
    atomic_store(&a->back[act], well ? 1 : -1);
    hayt_fn_finish_part(a);
}

static int hayt_fn_reached(void *who, int act, double until)
{
    HaytNeuralJob *a = (__bridge HaytNeuralJob *)who;
    uint64_t target = a->event_base + (uint64_t)act;
    for (;;) {
        for (int i = 0; i <= act; i++) if (atomic_load(&a->back[i]) < 0) return -1;
        if (atomic_load(&a->back[act])) return 1;
        if (a->done_event.signaledValue >= target) return 1;
        double now = hayt_fn_now();
        double left = until > 0 ? until - now : 1.0;
        if (left <= 0) return 0;
        uint64_t wait_ms = left > 0.004 ? 4 : (left > 0.001 ? (uint64_t)(left * 1e3) : 1);
        [a->done_event waitUntilSignaledValue:target timeoutMS:wait_ms];
    }
}

static int hayt_fn_calculates(void *who, int network, char *why, size_t room)
{
    HaytNeuralJob *a = (__bridge HaytNeuralJob *)who;
    return redstone_network(a->way, network, why, room);
}

static void hayt_fn_gives(void *who, int act)
{
    HaytNeuralJob *a = (__bridge HaytNeuralJob *)who;
    id<MTLCommandBuffer> cb = a->acts[act - 1];
    atomic_fetch_add(&a->parts, 1);
    a->sent_ns[act] = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    a->sent_media[act] = CACurrentMediaTime();
    [cb addCompletedHandler:^(id<MTLCommandBuffer> done) {
        hayt_fn_on_back(a, act, done);
    }];
    [cb commit];
}

static void hayt_fn_made(void *who, int shows)
{
    HaytNeuralJob *a = (__bridge HaytNeuralJob *)who;
    if (a->on_complete) a->on_complete(shows, a->acts[1]);
}

static void hayt_fn_real(void *who)
{
    (void)who;
}

static const struct rt_hands hayt_fn_hands = {
    hayt_fn_now, hayt_fn_reached, hayt_fn_calculates, hayt_fn_gives, hayt_fn_made, hayt_fn_real
};

static void *hayt_fn_worker(void *unused)
{
    (void)unused;
    pthread_setname_np("hayt-neural");
    pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0);
    if (!rs_deadline(3, 10))
        fprintf(stderr, "hayt_metal: HAYT_REDSTONE_NEURAL: macOS declined RT deadline policy\n");
    for (;;) {
        dispatch_semaphore_wait(hayt_fn_sem, DISPATCH_TIME_FOREVER);
        @autoreleasepool {
            os_unfair_lock_lock(&hayt_fn_lock);
            HaytNeuralJob *a = hayt_fn_next;
            hayt_fn_next = nil;
            os_unfair_lock_unlock(&hayt_fn_lock);
            if (!a) continue;
            char line[700] = "";
            rt_run(&hayt_fn_turn, &a->job, &hayt_fn_hands, (__bridge void *)a, line, sizeof line);
            hayt_fn_log(line);
            a->acts[0] = a->acts[1] = nil;
            if (a->way) { redstone_let_go(a->way); a->way = NULL; }
            hayt_fn_finish_part(a);
        }
    }
    return NULL;
}

static int hayt_fn_ensure(id<MTLDevice> dev)
{
    if (atomic_exchange(&hayt_fn_lost, 0)) hayt_fn_queue = nil;
    if (!hayt_fn_queue) {
        hayt_fn_queue = [dev newCommandQueueWithMaxCommandBufferCount:16];
        hayt_fn_queue.label = @"hayt.neural";
    }
    if (!hayt_fn_event) hayt_fn_event = [dev newSharedEvent];
    if (!hayt_fn_thread_state) {
        pthread_t th;
        hayt_fn_sem = dispatch_semaphore_create(0);
        hayt_fn_thread_state = (hayt_fn_sem && !pthread_create(&th, NULL, hayt_fn_worker, NULL)) ? 1 : -1;
        if (hayt_fn_thread_state > 0) pthread_detach(th);
    }
    return hayt_fn_thread_state > 0 && hayt_fn_queue && hayt_fn_event;
}

// Synchronous helper for Hayt's existing Redstone present path when HAYT_REDSTONE_NEURAL != 0.
// Runs Act 0 on `cb0`, overlaps NE execution on the dedicated hayt-neural RT thread, and
// executes Acts 1/2 on `hayt.neural` so the GPU/ANE split executes end-to-end safely without
// racing history swaps or changing the caller's drawable ownership.
static int hayt_fn_run_split(id<MTLDevice> dev, id<MTLCommandBuffer> cb0,
                             const struct redstone_picture *rp, double budget_s,
                             char *why, size_t room)
{
    if (!redstone_neural_asked() || !redstone_neural()) return -2;
    if (!hayt_fn_ensure(dev)) {
        if (why && room) snprintf(why, room, "ANE worker queue unavailable");
        return -1;
    }
    char line[300] = "";
    if (!rt_free(&hayt_fn_turn, hayt_fn_now(), line, sizeof line)) {
        hayt_fn_log(line);
        return 0;
    }
    hayt_fn_log(line);
    double needs = (redstone_neural_asked() == 2) ? 0.0 : redstone_neural_takes();
    if (!rt_takes(&hayt_fn_turn, hayt_fn_now(), needs, budget_s, line, sizeof line)) {
        hayt_fn_log(line);
        return -2; // fall back to GPU Redstone cleanly
    }
    hayt_fn_log(line);
    struct redstone_ahead *way = NULL;
    int got = redstone_ahead(cb0, rp, &way, why, room);
    if (got <= 0) return got;

    HaytNeuralJob *a = [HaytNeuralJob new];
    a->way = way;
    a->acts[0] = [hayt_fn_queue commandBuffer];
    a->acts[1] = [hayt_fn_queue commandBuffer];
    a->fence = [dev newFence];
    if (!a->acts[0] || !a->acts[1] || !a->fence ||
        !redstone_act(way, 1, a->acts[0], nil, why, room) ||
        !redstone_act(way, 2, a->acts[1], a->fence, why, room)) {
        redstone_let_go(way);
        return -1;
    }
    a->done_event = hayt_fn_event;
    a->event_base = hayt_fn_event_val + 1;
    hayt_fn_event_val += 3;
    [cb0 encodeSignalEvent:a->done_event value:a->event_base];
    [a->acts[0] encodeSignalEvent:a->done_event value:a->event_base + 1];
    [a->acts[1] encodeSignalEvent:a->done_event value:a->event_base + 2];
    double now = hayt_fn_now();
    a->job.asked = now;
    a->job.given = now;
    a->job.last = now + (budget_s > 0.008 ? budget_s : 0.030);
    a->sent_ns[0] = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    a->sent_media[0] = CACurrentMediaTime();
    atomic_store(&a->parts, 2);
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    __block int shown = 0;
    a->on_complete = ^(int s, id<MTLCommandBuffer> act2) {
        (void)act2;
        shown = s;
        dispatch_semaphore_signal(done);
    };
    [cb0 addCompletedHandler:^(id<MTLCommandBuffer> d) { hayt_fn_on_back(a, 0, d); }];
    [cb0 commit];
    rt_begins(&hayt_fn_turn, &a->job);
    os_unfair_lock_lock(&hayt_fn_lock);
    hayt_fn_next = a;
    os_unfair_lock_unlock(&hayt_fn_lock);
    dispatch_semaphore_signal(hayt_fn_sem);
    dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
    return shown ? 1 : 0;
}
