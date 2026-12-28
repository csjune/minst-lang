declare i32 @lml_tcp_recv(i64, ptr, i32, i32) nounwind
declare i32 @lml_tcp_send_timeout(i64, ptr, i32, i32) nounwind

@.tcp_failed = private constant [16 x i8] c"tcp recv failed\00"
@.tcp_timeout = private constant [17 x i8] c"tcp recv timeout\00"

define internal i1 @__minst_net_send_timeout(i64 %fd, %MinstList %data, i32 %ms) nounwind {
entry:
  %n = extractvalue %MinstList %data, 1
  %empty = icmp eq i64 %n, 0
  %large = icmp ugt i64 %n, 2147483647
  %skip = or i1 %empty, %large
  br i1 %skip, label %done, label %send
done:
  ret i1 %empty
send:
  %p = extractvalue %MinstList %data, 0
  %len = trunc i64 %n to i32
  %rc = call i32 @lml_tcp_send_timeout(i64 %fd, ptr %p, i32 %len, i32 %ms)
  %ok = icmp eq i32 %rc, 1
  ret i1 %ok
}

define internal { i8, %MinstList, %MinstStr } @__minst_net_tcp_recv(i64 %fd, i64 %cap, i32 %ms) nounwind {
entry:
  %zero = icmp eq i64 %cap, 0
  br i1 %zero, label %empty, label %check
check:
  %large = icmp ugt i64 %cap, 2147483647
  br i1 %large, label %failed, label %alloc
alloc:
  %p = call ptr @__minst_try_alloc(i64 %cap)
  %null = icmp eq ptr %p, null
  %len = trunc i64 %cap to i32
  ; A non-positive timeout means non-blocking in lml, not infinite wait.
  %blocking = icmp slt i32 %ms, 0
  %wait = select i1 %blocking, i32 60000, i32 %ms
  br i1 %null, label %failed, label %read
read:
  %rc = call i32 @lml_tcp_recv(i64 %fd, ptr %p, i32 %len, i32 %wait)
  %timeout = icmp eq i32 %rc, -1
  %retry = and i1 %blocking, %timeout
  br i1 %retry, label %read, label %check_rc
check_rc:
  %ok = icmp sgt i32 %rc, 0
  br i1 %ok, label %data, label %release
data:
  %count = zext i32 %rc to i64
  %l0 = insertvalue %MinstList zeroinitializer, ptr %p, 0
  %l1 = insertvalue %MinstList %l0, i64 %count, 1
  %l2 = insertvalue %MinstList %l1, i64 %cap, 2
  %result = insertvalue { i8, %MinstList, %MinstStr } zeroinitializer, %MinstList %l2, 1
  ret { i8, %MinstList, %MinstStr } %result
release:
  call void @__minst_free(ptr %p)
  %eof = icmp eq i32 %rc, 0
  br i1 %eof, label %empty, label %classify
empty:
  ret { i8, %MinstList, %MinstStr } zeroinitializer
classify:
  br i1 %timeout, label %timed_out, label %failed
timed_out:
  ret { i8, %MinstList, %MinstStr } { i8 1, %MinstList zeroinitializer, %MinstStr { ptr @.tcp_timeout, i64 16, i64 0 } }
failed:
  ret { i8, %MinstList, %MinstStr } { i8 1, %MinstList zeroinitializer, %MinstStr { ptr @.tcp_failed, i64 15, i64 0 } }
}
