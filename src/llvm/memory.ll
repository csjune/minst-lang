; --memory-check only. All metadata is allocated directly with lml, never via
; an instrumented allocator. A freed payload stays quarantined until normal exit:
; a new allocation cannot make a stale base pointer look live (ABA).
; key, logical bytes, monotonic id, origin, release, next, optional Drop type
%mc.record = type { ptr, i64, i64, ptr, ptr, ptr, ptr }
%mc.thread = type { i64, ptr, ptr }
; Quarantined owners live until finish. Grow their index with total entries,
; independently of the short-lived view chains. All table access is locked.
@mc.initial = internal global [16384 x ptr] zeroinitializer
@mc.owners = internal global ptr @mc.initial
@mc.capacity = internal global i64 16384
@mc.entries = internal global i64 0
@mc.serial = internal global i64 0
@mc.threads = internal global ptr null
@mc.thread_cache = internal global [64 x ptr] zeroinitializer, align 8
@mc.lock = internal global i32 0, align 4

declare i64 @lml_thread_current_id()
declare void @lml_cpu_relax() nounwind
declare void @lml_thread_yield() nounwind

@mc.msg.default = private constant [10 x i8] c"<runtime>\00"
@mc.msg.leak = private constant [44 x i8] c"memory error[M001]: live allocation at exit\00"
@mc.msg.free = private constant [49 x i8] c"memory error[M002]: invalid or duplicate release\00"
@mc.msg.read = private constant [51 x i8] c"memory error[M003]: invalid or released allocation\00"
@mc.msg.move = private constant [47 x i8] c"memory error[M004]: invalid ownership transfer\00"
@mc.msg.drop = private constant [45 x i8] c"memory error[M005]: missing or repeated Drop\00"
@mc.msg.id = private constant [3 x i8] c" #\00"
@mc.msg.type = private constant [8 x i8] c" type: \00"
@mc.msg.born = private constant [15 x i8] c"\0A  created at \00"
@mc.msg.died = private constant [16 x i8] c"\0A  released at \00"
@mc.msg.site = private constant [15 x i8] c"\0A  checked at \00"

; A single critical section protects insertion, lookup and release, as
; well as the per-thread site table (Zero-CRT workers have no platform TLS).
define internal void @mc.enter() nounwind {
entry:
  br label %try
try:
  %count = phi i32 [ 0, %entry ], [ %next, %relax ], [ 0, %yield ]
  %pair = cmpxchg ptr @mc.lock, i32 0, i32 1 acquire monotonic
  %ok = extractvalue { i32, i1 } %pair, 1
  br i1 %ok, label %done, label %spin
spin:
  %spins = phi i32 [ %count, %try ], [ %next, %relax ]
  %tired = icmp uge i32 %spins, 64
  br i1 %tired, label %yield, label %relax
relax:
  call void @lml_cpu_relax()
  %next = add i32 %spins, 1
  %cur = load atomic i32, ptr @mc.lock monotonic, align 4
  %free = icmp eq i32 %cur, 0
  br i1 %free, label %try, label %spin
yield:
  call void @lml_thread_yield()
  br label %try
done:
  ret void
}

define internal void @mc.leave() nounwind {
entry:
  store atomic i32 0, ptr @mc.lock release, align 4
  ret void
}

define internal ptr @mc.metadata(i64 %n) nounwind {
entry:
  %raw = call ptr @lml_alloc(i64 %n)
  %valid = call ptr @__minst_require_memory(ptr %raw)
  ret ptr %valid
}

; Caller holds the lock. Return the address of the current thread's site.
define internal ptr @mc.thread.site() nounwind {
entry:
  %tid = call i64 @lml_thread_current_id()
  %mix = mul i64 %tid, -7046029254386353131
  %idx = lshr i64 %mix, 58
  %cache_slot = getelementptr [64 x ptr], ptr @mc.thread_cache, i64 0, i64 %idx
  %cached = load ptr, ptr %cache_slot, align 8
  %has_cached = icmp ne ptr %cached, null
  br i1 %has_cached, label %check_cache, label %miss
check_cache:
  %cached_id = load i64, ptr %cached
  %cache_hit = icmp eq i64 %tid, %cached_id
  br i1 %cache_hit, label %found, label %miss
miss:
  %head = load ptr, ptr @mc.threads
  br label %loop
loop:
  %node = phi ptr [ %head, %miss ], [ %next, %advance ]
  %missing = icmp eq ptr %node, null
  br i1 %missing, label %create, label %inspect
inspect:
  %id = load i64, ptr %node
  %hit = icmp eq i64 %tid, %id
  br i1 %hit, label %update_cache, label %advance
advance:
  %link = getelementptr %mc.thread, ptr %node, i32 0, i32 2
  %next = load ptr, ptr %link
  br label %loop
create:
  %fresh = call ptr @mc.metadata(i64 ptrtoint (ptr getelementptr (%mc.thread, ptr null, i64 1) to i64))
  %t0 = insertvalue %mc.thread zeroinitializer, i64 %tid, 0
  %t1 = insertvalue %mc.thread %t0, ptr @mc.msg.default, 1
  %t2 = insertvalue %mc.thread %t1, ptr %head, 2
  store %mc.thread %t2, ptr %fresh
  store ptr %fresh, ptr @mc.threads
  br label %update_cache
update_cache:
  %resolved = phi ptr [ %node, %inspect ], [ %fresh, %create ]
  store ptr %resolved, ptr %cache_slot, align 8
  br label %found
found:
  %record = phi ptr [ %cached, %check_cache ], [ %resolved, %update_cache ]
  %slot = getelementptr %mc.thread, ptr %record, i32 0, i32 1
  ret ptr %slot
}

define internal void @mc.site(ptr %location) nounwind {
entry:
  call void @mc.enter()
  %slot = call ptr @mc.thread.site()
  store ptr %location, ptr %slot
  call void @mc.leave()
  ret void
}

define internal void @mc.text(ptr %s) nounwind {
entry:
  %n = call i64 @lml_strnlen(ptr %s, i64 2147483647)
  %len = trunc i64 %n to i32
  call void @lml_stderr_write(ptr %s, i32 %len)
  ret void
}

; All failures are terminal, with the ledger still locked. Do not recurse
; through a Minst formatting or allocation helper while printing a diagnostic.
define internal void @mc.fail(ptr %message, ptr %record) noreturn nounwind {
entry:
  %buf = alloca %struct.LmlByteBuf
  call void @mc.text(ptr %message)
  %missing = icmp eq ptr %record, null
  br i1 %missing, label %where, label %detail
detail:
  %r = load %mc.record, ptr %record
  %id = extractvalue %mc.record %r, 2
  %born = extractvalue %mc.record %r, 3
  %died = extractvalue %mc.record %r, 4
  %ty = extractvalue %mc.record %r, 6
  call void @mc.text(ptr @mc.msg.id)
  call void @lml_buf_init(ptr %buf)
  call void @lml_fmt_u64(ptr %buf, i64 %id)
  %data = load ptr, ptr %buf
  %lp = getelementptr %struct.LmlByteBuf, ptr %buf, i32 0, i32 1
  %len = load i32, ptr %lp
  call void @lml_stderr_write(ptr %data, i32 %len)
  call void @lml_buf_free(ptr %buf)
  %custom = icmp ne ptr %ty, null
  br i1 %custom, label %type, label %origin
type:
  call void @mc.text(ptr @mc.msg.type)
  call void @mc.text(ptr %ty)
  br label %origin
origin:
  call void @mc.text(ptr @mc.msg.born)
  call void @mc.text(ptr %born)
  %released = icmp ne ptr %died, null
  br i1 %released, label %released_at, label %where
released_at:
  call void @mc.text(ptr @mc.msg.died)
  call void @mc.text(ptr %died)
  br label %where
where:
  call void @mc.text(ptr @mc.msg.site)
  %slot = call ptr @mc.thread.site()
  %location = load ptr, ptr %slot
  call void @mc.text(ptr %location)
  call void @mc.text(ptr @.str_nl)
  call void @lml_exit(i32 72)
  unreachable
}

define internal ptr @mc.bucket(ptr %table, i64 %capacity, ptr %key) nounwind {
entry:
  %addr = ptrtoint ptr %key to i64
  %hash = call i64 @__minst_hash_u64(i64 %addr)
  %mask = sub i64 %capacity, 1
  %index = and i64 %hash, %mask
  %slot = getelementptr ptr, ptr %table, i64 %index
  ret ptr %slot
}

define internal ptr @mc.owner.bucket(ptr %key) nounwind {
entry:
  %table = load ptr, ptr @mc.owners
  %capacity = load i64, ptr @mc.capacity
  %slot = call ptr @mc.bucket(ptr %table, i64 %capacity, ptr %key)
  ret ptr %slot
}

; Called inside mc.register before taking a bucket address. Re-link records
; in place so custom Drop tokens, source sites and quarantine remain valid.
define internal void @mc.reserve.owner() nounwind {
entry:
  %entries = load i64, ptr @mc.entries
  %capacity = load i64, ptr @mc.capacity
  %full = icmp eq i64 %entries, %capacity
  br i1 %full, label %grow, label %reserved
grow:
  %old = load ptr, ptr @mc.owners
  %size = call i64 @__minst_size_mul(i64 %capacity, i64 2)
  %bytes = call i64 @__minst_size_mul(i64 %size, i64 8)
  %new = call ptr @mc.metadata(i64 %bytes)
  %zero = call ptr @memset(ptr %new, i32 0, i64 %bytes)
  br label %bucket
bucket:
  %i = phi i64 [ 0, %grow ], [ %next_index, %advance ]
  %slot = getelementptr ptr, ptr %old, i64 %i
  %head = load ptr, ptr %slot
  store ptr null, ptr %slot
  br label %chain
chain:
  %r = phi ptr [ %head, %bucket ], [ %next, %insert ]
  %empty = icmp eq ptr %r, null
  br i1 %empty, label %advance, label %insert
insert:
  %key = load ptr, ptr %r
  %dest = call ptr @mc.bucket(ptr %new, i64 %size, ptr %key)
  %first = load ptr, ptr %dest
  %link = getelementptr %mc.record, ptr %r, i32 0, i32 5
  %next = load ptr, ptr %link
  store ptr %first, ptr %link
  store ptr %r, ptr %dest
  br label %chain
advance:
  %next_index = add i64 %i, 1
  %end = icmp eq i64 %next_index, %capacity
  br i1 %end, label %publish, label %bucket
publish:
  store ptr %new, ptr @mc.owners
  store i64 %size, ptr @mc.capacity
  %static = icmp eq ptr %old, @mc.initial
  br i1 %static, label %reserved, label %release
release:
  call void @lml_free(ptr %old)
  br label %reserved
reserved:
  %count = add i64 %entries, 1
  store i64 %count, ptr @mc.entries
  ret void
}

; Caller holds the lock. The records themselves never move.
define internal ptr @mc.find(ptr %bucket, ptr %key) nounwind {
entry:
  %head = load ptr, ptr %bucket
  br label %loop
loop:
  %r = phi ptr [ %head, %entry ], [ %next, %advance ]
  %missing = icmp eq ptr %r, null
  br i1 %missing, label %done, label %inspect
inspect:
  %p = load ptr, ptr %r
  %hit = icmp eq ptr %key, %p
  br i1 %hit, label %done, label %advance
advance:
  %link = getelementptr %mc.record, ptr %r, i32 0, i32 5
  %next = load ptr, ptr %link
  br label %loop
done:
  ret ptr %r
}

; Caller holds the lock. Tokens are independent of data and metadata reuse.
define internal i64 @mc.next_id() nounwind {
entry:
  %last = load i64, ptr @mc.serial
  %id = add i64 %last, 1
  store i64 %id, ptr @mc.serial
  ret i64 %id
}

; A native host can lend a fixed-size MinstList for a synchronous call.
; Keep an independent chain of live scopes, keyed by the external data pointer.
; The first field has the common diagnostic/link layout. The second pins the
; address of the descriptor (which may be embedded in a larger record).
%mc.borrow = type { %mc.record, ptr }
@mc.borrows = internal global [16384 x ptr] zeroinitializer
@mc.msg.borrow = private constant [54 x i8] c"memory error[M006]: invalid or unbalanced list borrow\00"

; Caller holds the ledger lock. Neither a null array with a positive length
; nor a descriptor with spare capacity is a fixed-size view.
define internal %MinstList @mc.view(ptr %slot) nounwind {
entry:
  %missing = icmp eq ptr %slot, null
  br i1 %missing, label %fail, label %read
read:
  %view = load %MinstList, ptr %slot
  %base = extractvalue %MinstList %view, 0
  %n = extractvalue %MinstList %view, 1
  %cap = extractvalue %MinstList %view, 2
  %absent = icmp eq ptr %base, null
  %nonempty = icmp ne i64 %n, 0
  %invalid = and i1 %absent, %nonempty
  %negative = icmp slt i64 %n, 0
  %resizable = icmp ne i64 %n, %cap
  %bad = or i1 %negative, %resizable
  %reject = or i1 %invalid, %bad
  br i1 %reject, label %fail, label %ok
fail:
  call void @mc.fail(ptr @mc.msg.borrow, ptr null)
  unreachable
ok:
  ret %MinstList %view
}

define i64 @__minst_begin_list_borrow(ptr %slot) nounwind {
entry:
  call void @mc.enter()
  %view = call %MinstList @mc.view(ptr %slot)
  %data = extractvalue %MinstList %view, 0
  %len = extractvalue %MinstList %view, 1
  ; Empty views also have balanced scopes, even with null storage.
  %owned = call ptr @mc.owner.bucket(ptr %data)
  %record = call ptr @mc.find(ptr %owned, ptr %data)
  %unknown = icmp eq ptr %record, null
  br i1 %unknown, label %new, label %inspect
inspect:
  ; A native callback can reborrow a live managed array. It cannot revive a
  ; released allocation or turn a custom Drop token into list storage.
  %info = load %mc.record, ptr %record
  %release = extractvalue %mc.record %info, 4
  %type = extractvalue %mc.record %info, 6
  %dead = icmp ne ptr %release, null
  %custom = icmp ne ptr %type, null
  %invalid = or i1 %dead, %custom
  br i1 %invalid, label %fail, label %new
fail:
  call void @mc.fail(ptr @mc.msg.borrow, ptr %record)
  unreachable
new:
  %node = call ptr @mc.metadata(i64 ptrtoint (ptr getelementptr (%mc.borrow, ptr null, i64 1) to i64))
  %bucket = call ptr @mc.bucket(ptr @mc.borrows, i64 16384, ptr %data)
  %head = load ptr, ptr %bucket
  %site_ptr = call ptr @mc.thread.site()
  %site = load ptr, ptr %site_ptr
  %id = call i64 @mc.next_id()
  %r0 = insertvalue %mc.record zeroinitializer, ptr %data, 0
  %r1 = insertvalue %mc.record %r0, i64 %len, 1
  %r2 = insertvalue %mc.record %r1, i64 %id, 2
  %r3 = insertvalue %mc.record %r2, ptr %site, 3
  %r5 = insertvalue %mc.record %r3, ptr %head, 5
  %b0 = insertvalue %mc.borrow poison, %mc.record %r5, 0
  %b1 = insertvalue %mc.borrow %b0, ptr %slot, 1
  store %mc.borrow %b1, ptr %node
  store ptr %node, ptr %bucket
  call void @mc.leave()
  ret i64 %id
}

; Different callers can lend the same base concurrently. Retire only the
; matching scope, even when another call returned in a different order.
define void @__minst_end_list_borrow(ptr %slot, i64 %id) nounwind {
entry:
  call void @mc.enter()
  %view = call %MinstList @mc.view(ptr %slot)
  %data = extractvalue %MinstList %view, 0
  %len = extractvalue %MinstList %view, 1
  %bucket = call ptr @mc.bucket(ptr @mc.borrows, i64 16384, ptr %data)
  br label %loop
loop:
  %link = phi ptr [ %bucket, %entry ], [ %next_link, %advance ]
  %node = load ptr, ptr %link
  %missing = icmp eq ptr %node, null
  br i1 %missing, label %fail, label %match
match:
  %loan = load %mc.borrow, ptr %node
  %token = extractvalue %mc.borrow %loan, 0, 2
  %hit = icmp eq i64 %id, %token
  br i1 %hit, label %verify, label %advance
advance:
  %next_link = getelementptr %mc.record, ptr %node, i32 0, i32 5
  br label %loop
verify:
  %base = extractvalue %mc.borrow %loan, 0, 0
  %length = extractvalue %mc.borrow %loan, 0, 1
  %origin = extractvalue %mc.borrow %loan, 1
  %same_base = icmp eq ptr %data, %base
  %same_len = icmp eq i64 %len, %length
  %same_slot = icmp eq ptr %slot, %origin
  %same_view = and i1 %same_base, %same_len
  %valid = and i1 %same_view, %same_slot
  br i1 %valid, label %unlink, label %fail
fail:
  %bad = phi ptr [ null, %loop ], [ %node, %verify ]
  call void @mc.fail(ptr @mc.msg.borrow, ptr %bad)
  unreachable
unlink:
  %next = extractvalue %mc.borrow %loan, 0, 5
  store ptr %next, ptr %link
  call void @lml_free(ptr %node)
  br label %done
done:
  call void @mc.leave()
  ret void
}

; Only list reads and bounded element writes can use external storage.
; A shorter or longer overlapping view must not mask an expired length.
define internal i1 @mc.has_view(ptr %bucket, ptr %key, i64 %len) nounwind {
entry:
  %head = load ptr, ptr %bucket
  br label %loop
loop:
  %node = phi ptr [ %head, %entry ], [ %next, %inspect ]
  %empty = icmp eq ptr %node, null
  br i1 %empty, label %done, label %inspect
inspect:
  %record = load %mc.record, ptr %node
  %data = extractvalue %mc.record %record, 0
  %n = extractvalue %mc.record %record, 1
  %next = extractvalue %mc.record %record, 5
  %base = icmp eq ptr %key, %data
  %length = icmp eq i64 %len, %n
  %found = and i1 %base, %length
  br i1 %found, label %done, label %loop
done:
  %ok = phi i1 [ false, %loop ], [ true, %inspect ]
  ret i1 %ok
}

; A custom Drop value carries its own record pointer. An owned buffer is keyed
; by its base address, including buffers adopted from the lml adapters.
define internal ptr @mc.register(ptr %data, i64 %bytes, ptr %type) nounwind {
entry:
  %r = call ptr @mc.metadata(i64 ptrtoint (ptr getelementptr (%mc.record, ptr null, i64 1) to i64))
  %custom = icmp ne ptr %type, null
  %key = select i1 %custom, ptr %r, ptr %data
  call void @mc.enter()
  call void @mc.reserve.owner()
  %bucket = call ptr @mc.owner.bucket(ptr %key)
  %previous = call ptr @mc.find(ptr %bucket, ptr %key)
  %duplicate = icmp ne ptr %previous, null
  br i1 %duplicate, label %fail, label %borrow
borrow:
  %views = call ptr @mc.bucket(ptr @mc.borrows, i64 16384, ptr %key)
  %loan = call ptr @mc.find(ptr %views, ptr %key)
  %active = icmp ne ptr %loan, null
  br i1 %active, label %conflict, label %insert
conflict:
  call void @mc.fail(ptr @mc.msg.move, ptr %loan)
  unreachable
fail:
  call void @mc.fail(ptr @mc.msg.move, ptr %previous)
  unreachable
insert:
  %slot = call ptr @mc.thread.site()
  %site = load ptr, ptr %slot
  %id = call i64 @mc.next_id()
  %head = load ptr, ptr %bucket
  %r0 = insertvalue %mc.record zeroinitializer, ptr %key, 0
  %r1 = insertvalue %mc.record %r0, i64 %bytes, 1
  %r2 = insertvalue %mc.record %r1, i64 %id, 2
  %r3 = insertvalue %mc.record %r2, ptr %site, 3
  %r5 = insertvalue %mc.record %r3, ptr %head, 5
  %r6 = insertvalue %mc.record %r5, ptr %type, 6
  store %mc.record %r6, ptr %r
  store ptr %r, ptr %bucket
  call void @mc.leave()
  ret ptr %key
}

define internal i64 @mc.check(ptr %key, ptr %error, i1 %custom, i1 %release) nounwind {
entry:
  %n = call i64 @mc.validate(ptr %key, ptr %error, i1 %custom, i1 %release, i64 -1)
  ret i64 %n
}

define internal i64 @mc.validate(ptr %key, ptr %error, i1 %custom, i1 %release, i64 %list_len) nounwind {
entry:
  %views = call ptr @mc.bucket(ptr @mc.borrows, i64 16384, ptr %key)
  %moving = icmp eq ptr %error, @mc.msg.move
  %exclusive = or i1 %moving, %release
  call void @mc.enter()
  br i1 %exclusive, label %conflict, label %read
conflict:
  %loan = call ptr @mc.find(ptr %views, ptr %key)
  %borrowed = icmp ne ptr %loan, null
  br i1 %borrowed, label %in_use, label %lookup
in_use:
  call void @mc.fail(ptr %error, ptr %loan)
  unreachable
read:
  ; A live fixed view already pins its storage. No owner can be released
  ; or adopted while it is lent. Avoid a walk through quarantined records
  ; for each element in a native framebuffer or other borrowed array.
  %list = icmp sge i64 %list_len, 0
  br i1 %list, label %view, label %lookup
view:
  %active = call i1 @mc.has_view(ptr %views, ptr %key, i64 %list_len)
  br i1 %active, label %lent, label %lookup
lent:
  call void @mc.leave()
  ret i64 0
lookup:
  %bucket = call ptr @mc.owner.bucket(ptr %key)
  %r = call ptr @mc.find(ptr %bucket, ptr %key)
  %missing = icmp eq ptr %r, null
  br i1 %missing, label %fail, label %inspect
inspect:
  %info = load %mc.record, ptr %r
  %bytes = extractvalue %mc.record %info, 1
  %died = extractvalue %mc.record %info, 4
  %type = extractvalue %mc.record %info, 6
  %dead = icmp ne ptr %died, null
  %resource = icmp ne ptr %type, null
  %wrong = xor i1 %resource, %custom
  %bad = or i1 %dead, %wrong
  br i1 %bad, label %fail, label %valid
fail:
  call void @mc.fail(ptr %error, ptr %r)
  unreachable
valid:
  br i1 %release, label %retire, label %done
retire:
  %slot = call ptr @mc.thread.site()
  %site = load ptr, ptr %slot
  %end = getelementptr %mc.record, ptr %r, i32 0, i32 4
  store ptr %site, ptr %end
  br label %done
done:
  call void @mc.leave()
  ret i64 %bytes
}

define internal void @mc.access(ptr %key, ptr %error, i64 %list_len) nounwind {
entry:
  %empty = icmp eq ptr %key, null
  br i1 %empty, label %done, label %inspect
inspect:
  call i64 @mc.validate(ptr %key, ptr %error, i1 false, i1 false, i64 %list_len)
  br label %done
done:
  ret void
}

; Transfer from an empty owner is invalid even for empty lists/static strings.
define internal void @mc.move(ptr %flag) nounwind {
entry:
  %live = load i1, ptr %flag
  br i1 %live, label %take, label %fail
fail:
  call void @mc.enter()
  call void @mc.fail(ptr @mc.msg.move, ptr null)
  unreachable
take:
  store i1 false, ptr %flag
  ret void
}

; Realloc must not let lml recycle the old address. The old logical capacity
; limits the copy, including when the original buffer was adopted from lml.
define internal ptr @mc.realloc(ptr %old, i64 %size) nounwind {
entry:
  %new = call ptr @__minst_alloc(i64 %size)
  %empty = icmp eq ptr %old, null
  br i1 %empty, label %done, label %copy
copy:
  %bytes = call i64 @mc.check(ptr %old, ptr @mc.msg.free, i1 false, i1 true)
  %shorter = icmp ult i64 %size, %bytes
  %n = select i1 %shorter, i64 %size, i64 %bytes
  call ptr @memcpy(ptr %new, ptr %old, i64 %n)
  %c = atomicrmw sub ptr @__minst_live_allocs, i64 1 monotonic
  br label %done
done:
  ret ptr %new
}

; All parallel callbacks have joined by normal return. Diagnose the first
; unretired record, not just a nonzero net allocation count.
define internal void @mc.finish() nounwind {
entry:
  call void @mc.enter()
  %table = load ptr, ptr @mc.owners
  %capacity = load i64, ptr @mc.capacity
  br label %views
views:
  %v = phi i64 [ 0, %entry ], [ %next_view, %balanced ]
  %loans = getelementptr [16384 x ptr], ptr @mc.borrows, i64 0, i64 %v
  %loan = load ptr, ptr %loans
  %unbalanced = icmp ne ptr %loan, null
  br i1 %unbalanced, label %unfinished, label %balanced
balanced:
  %next_view = add i64 %v, 1
  %all = icmp eq i64 %next_view, 16384
  br i1 %all, label %owned, label %views
unfinished:
  call void @mc.fail(ptr @mc.msg.borrow, ptr %loan)
  unreachable
owned:
  %i = phi i64 [ 0, %balanced ], [ %next_index, %advance ]
  %ptr = getelementptr ptr, ptr %table, i64 %i
  %head = load ptr, ptr %ptr
  br label %list
list:
  %r = phi ptr [ %head, %owned ], [ %next, %dispose ]
  %empty = icmp eq ptr %r, null
  br i1 %empty, label %advance, label %inspect
inspect:
  %info = load %mc.record, ptr %r
  %data = extractvalue %mc.record %info, 0
  %died = extractvalue %mc.record %info, 4
  %next = extractvalue %mc.record %info, 5
  %type = extractvalue %mc.record %info, 6
  %custom = icmp ne ptr %type, null
  %live = icmp eq ptr %died, null
  br i1 %live, label %fail, label %retired
fail:
  %msg = select i1 %custom, ptr @mc.msg.drop, ptr @mc.msg.leak
  call void @mc.fail(ptr %msg, ptr %r)
  unreachable
retired:
  br i1 %custom, label %dispose, label %payload
payload:
  call void @lml_free(ptr %data)
  br label %dispose
dispose:
  call void @lml_free(ptr %r)
  br label %list
advance:
  store ptr null, ptr %ptr
  %next_index = add i64 %i, 1
  %end = icmp eq i64 %next_index, %capacity
  br i1 %end, label %reset, label %owned
reset:
  store ptr @mc.initial, ptr @mc.owners
  store i64 16384, ptr @mc.capacity
  store i64 0, ptr @mc.entries
  %static = icmp eq ptr %table, @mc.initial
  br i1 %static, label %threads, label %release
release:
  call void @lml_free(ptr %table)
  br label %threads
threads:
  %first = load ptr, ptr @mc.threads
  br label %cleanup
cleanup:
  %t = phi ptr [ %first, %threads ], [ %more, %free_thread ]
  %stop = icmp eq ptr %t, null
  br i1 %stop, label %done, label %free_thread
free_thread:
  %link = getelementptr %mc.thread, ptr %t, i32 0, i32 2
  %more = load ptr, ptr %link
  call void @lml_free(ptr %t)
  br label %cleanup
done:
  store ptr null, ptr @mc.threads
  call ptr @memset(ptr @mc.thread_cache, i32 0, i64 512)
  call void @mc.leave()
  ret void
}
