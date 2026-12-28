declare float @lml_audio_sample_linear(ptr, i32, double, i1) nounwind
declare void @lml_audio_mix_s16(ptr, ptr, ptr, i32, i32, i32) nounwind

define internal float @__minst_sample(%MinstList %samples, double %pos, i1 %wrap) nounwind {
entry:
  %p = extractvalue %MinstList %samples, 0
  %n = extractvalue %MinstList %samples, 1
  %len = trunc i64 %n to i32
  %v = call float @lml_audio_sample_linear(ptr %p, i32 %len, double %pos, i1 %wrap)
  ret float %v
}

; The synchronous mixer requests chunks. Keep the cursor local to each call.
define internal void @__minst_pcm_copy(ptr %cursor, ptr %dst, i32 %count, i32 %rate, i32 %channels) nounwind {
entry:
  %src = load ptr, ptr %cursor, align 8
  %n = zext i32 %count to i64
  %bytes = shl i64 %n, 2
  %copied = call ptr @minst.copy(ptr %dst, ptr %src, i64 %bytes)
  %next = getelementptr float, ptr %src, i64 %n
  store ptr %next, ptr %cursor, align 8
  ret void
}

define internal %MinstList @__minst_pcm16(%MinstList %samples) nounwind {
entry:
  %cursor = alloca ptr, align 8
  %p = extractvalue %MinstList %samples, 0
  %n = extractvalue %MinstList %samples, 1
  %len = trunc i64 %n to i32
  %bytes = shl i64 %n, 1
  %out = call ptr @__minst_try_alloc(i64 %bytes)
  %oom = icmp eq ptr %out, null
  br i1 %oom, label %fail, label %mix
fail:
  ret %MinstList zeroinitializer
mix:
  store ptr %p, ptr %cursor, align 8
  call void @lml_audio_mix_s16(ptr @__minst_pcm_copy, ptr %cursor, ptr %out, i32 %len, i32 48000, i32 1)
  %l0 = insertvalue %MinstList poison, ptr %out, 0
  %l1 = insertvalue %MinstList %l0, i64 %n, 1
  %l2 = insertvalue %MinstList %l1, i64 %n, 2
  ret %MinstList %l2
}
; Handle, sample count, worker-only cursor and the immutable interleaved PCM.
%MinstPlayback = type { ptr, i64, i64, [0 x i16] }
declare ptr @lml_audio_start(ptr, ptr, i32, i32) nounwind
declare void @lml_audio_stop(ptr) nounwind

define internal void @__minst_loop_pcm(ptr %ctx, ptr %dst, i32 %frames, i32 %rate, i32 %channels) nounwind {
entry:
  %lp = getelementptr %MinstPlayback, ptr %ctx, i32 0, i32 1
  %cp = getelementptr %MinstPlayback, ptr %ctx, i32 0, i32 2
  %data = getelementptr %MinstPlayback, ptr %ctx, i32 0, i32 3
  %n = load i64, ptr %lp, align 8
  %start = load i64, ptr %cp, align 8
  %f = zext i32 %frames to i64
  %c = zext i32 %channels to i64
  %count = mul i64 %f, %c
  br label %loop
loop:
  %i = phi i64 [ 0, %entry ], [ %next, %copy ]
  %pos = phi i64 [ %start, %entry ], [ %cursor, %copy ]
  %more = icmp ult i64 %i, %count
  br i1 %more, label %copy, label %done
copy:
  %src = getelementptr i16, ptr %data, i64 %pos
  %sample = load i16, ptr %src, align 2
  %slot = getelementptr i16, ptr %dst, i64 %i
  store i16 %sample, ptr %slot, align 2
  %inc = add i64 %pos, 1
  %wrap = icmp eq i64 %inc, %n
  %cursor = select i1 %wrap, i64 0, i64 %inc
  %next = add i64 %i, 1
  br label %loop
done:
  store i64 %pos, ptr %cp, align 8
  ret void
}

define internal i64 @__minst_audio_play(%MinstList %pcm, i32 %rate, i32 %channels) nounwind {
entry:
  %src = extractvalue %MinstList %pcm, 0
  %n = extractvalue %MinstList %pcm, 1
  %bytes = shl i64 %n, 1
  %size = call i64 @__minst_size_add(i64 %bytes, i64 ptrtoint (ptr getelementptr (%MinstPlayback, ptr null, i32 1) to i64))
  %ctx = call ptr @__minst_try_alloc(i64 %size)
  %oom = icmp eq ptr %ctx, null
  br i1 %oom, label %fail, label %start
start:
  %lp = getelementptr %MinstPlayback, ptr %ctx, i32 0, i32 1
  %cp = getelementptr %MinstPlayback, ptr %ctx, i32 0, i32 2
  %data = getelementptr %MinstPlayback, ptr %ctx, i32 0, i32 3
  store i64 %n, ptr %lp, align 8
  store i64 0, ptr %cp, align 8
  %copy = call ptr @minst.copy(ptr %data, ptr %src, i64 %bytes)
  %device = call ptr @lml_audio_start(ptr @__minst_loop_pcm, ptr %ctx, i32 %rate, i32 %channels)
  %failed = icmp eq ptr %device, null
  br i1 %failed, label %release, label %done
release:
  call void @__minst_free(ptr %ctx)
  br label %fail
fail:
  ret i64 0
done:
  store ptr %device, ptr %ctx, align 8
  %handle = ptrtoint ptr %ctx to i64
  ret i64 %handle
}

define internal void @__minst_audio_stop(i64 %handle) nounwind {
entry:
  %ctx = inttoptr i64 %handle to ptr
  %device = load ptr, ptr %ctx, align 8
  call void @lml_audio_stop(ptr %device)
  call void @__minst_free(ptr %ctx)
  ret void
}
