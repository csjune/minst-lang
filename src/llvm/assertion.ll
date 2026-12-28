; The host keeps the source location and type for each site. Only the site
; index and two unformatted operand bit patterns cross the process boundary.
@test.reporting = internal global i32 0, align 4

define internal void @test.fail(i32 %line, i64 %id, i64 %left, i64 %right) noreturn nounwind {
entry:
  %record = alloca [5 x i64], align 8
  ; The first failing worker owns the report until process exit. A second
  ; worker must neither write another record nor terminate the first writer.
  %claim = cmpxchg ptr @test.reporting, i32 0, i32 1 monotonic monotonic
  %first = extractvalue { i32, i1 } %claim, 1
  br i1 %first, label %report, label %wait
wait:
  %done = load atomic i32, ptr @test.reporting acquire, align 4
  %ready = icmp eq i32 %done, 2
  br i1 %ready, label %exit, label %wait
exit:
  call void @lml_exit(i32 1)
  unreachable
report:
  call void @minst.assert_message(i32 %line)
  store [8 x i8] c"\00minst:A", ptr %record, align 8
  %a = getelementptr inbounds i64, ptr %record, i64 1
  %b = getelementptr inbounds i64, ptr %record, i64 2
  %c = getelementptr inbounds i64, ptr %record, i64 3
  store i64 %id, ptr %a, align 8
  store i64 %left, ptr %b, align 8
  store i64 %right, ptr %c, align 8
  %end = getelementptr inbounds i64, ptr %record, i64 4
  store [8 x i8] c"\00minst:a", ptr %end, align 8
  call void @lml_stderr_write(ptr %record, i32 40)
  call void @minst.assert_exit()
  unreachable
}
