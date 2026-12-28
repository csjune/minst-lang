declare ptr @lml_window_open(ptr, i32, i32, i32, i32) nounwind
declare void @lml_window_close(ptr) nounwind
declare i32 @lml_window_poll_event(ptr, i32, ptr) nounwind
declare i32 @lml_window_present(ptr, ptr, i32, i32) nounwind

define internal i64 @__minst_window_open(%MinstStr %title, i32 %w, i32 %h) nounwind {
entry:
  %p = extractvalue %MinstStr %title, 0
  %win = call ptr @lml_window_open(ptr %p, i32 %w, i32 %h, i32 1, i32 1)
  %handle = ptrtoint ptr %win to i64
  ret i64 %handle
}

define internal void @__minst_window_close(i64 %handle) nounwind {
entry:
  %win = inttoptr i64 %handle to ptr
  call void @lml_window_close(ptr %win)
  ret void
}

; Event mirrors the 56-byte LmlOsEvent (including key and pointer records).
define internal i1 @__minst_window_poll(i64 %handle, i32 %ms, ptr %event) nounwind {
entry:
  %win = inttoptr i64 %handle to ptr
  %rc = call i32 @lml_window_poll_event(ptr %win, i32 %ms, ptr %event)
  %ok = icmp sgt i32 %rc, 0
  ret i1 %ok
}

define internal i1 @__minst_window_present(i64 %handle, %MinstList %pixels, i32 %w, i32 %h) nounwind {
entry:
  %win = inttoptr i64 %handle to ptr
  %p = extractvalue %MinstList %pixels, 0
  %rc = call i32 @lml_window_present(ptr %win, ptr %p, i32 %w, i32 %h)
  %ok = icmp sgt i32 %rc, 0
  ret i1 %ok
}
