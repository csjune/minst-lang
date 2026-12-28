; Test-only counters. Workers add to the same four totals as the caller.
@test.allocations = internal global i64 0, align 8
@test.allocated_bytes = internal global i64 0, align 8
@test.copies = internal global i64 0, align 8
@test.copied_bytes = internal global i64 0, align 8

define internal void @test.allocated(i64 %n) nounwind {
entry:
  %count = atomicrmw add ptr @test.allocations, i64 1 monotonic
  %bytes = atomicrmw add ptr @test.allocated_bytes, i64 %n monotonic
  ret void
}

define internal void @test.copied(i64 %n) nounwind {
entry:
  %count = atomicrmw add ptr @test.copies, i64 1 monotonic
  %bytes = atomicrmw add ptr @test.copied_bytes, i64 %n monotonic
  ret void
}

; One fixed-size write to the runner's pipe. Never allocate or format here.
define internal void @test.report() nounwind {
entry:
  %record = alloca [6 x i64], align 8
  store [8 x i8] c"\00minst:C", ptr %record, align 8
  %n = load atomic i64, ptr @test.allocations monotonic, align 8
  %bytes = load atomic i64, ptr @test.allocated_bytes monotonic, align 8
  %copies = load atomic i64, ptr @test.copies monotonic, align 8
  %copied = load atomic i64, ptr @test.copied_bytes monotonic, align 8
  %a = getelementptr inbounds i64, ptr %record, i64 1
  %b = getelementptr inbounds i64, ptr %record, i64 2
  %c = getelementptr inbounds i64, ptr %record, i64 3
  %d = getelementptr inbounds i64, ptr %record, i64 4
  store i64 %n, ptr %a, align 8
  store i64 %bytes, ptr %b, align 8
  store i64 %copies, ptr %c, align 8
  store i64 %copied, ptr %d, align 8
  %end = getelementptr inbounds i64, ptr %record, i64 5
  store [8 x i8] c"\00minst:c", ptr %end, align 8
  call void @lml_stderr_write(ptr %record, i32 48)
  ret void
}
