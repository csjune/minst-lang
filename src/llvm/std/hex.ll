%struct.LmlIVec2 = type { i32, i32 }
declare %struct.LmlIVec2 @lml_hex_neighbor(i32, i32, i32, i32) nounwind

define internal void @__minst_hex_neighbor(i32 %x, i32 %y, i32 %dir, i32 %steps, ptr %out_x, ptr %out_y) nounwind {
entry:
  %cell = call %struct.LmlIVec2 @lml_hex_neighbor(i32 %x, i32 %y, i32 %dir, i32 %steps)
  %nx = extractvalue %struct.LmlIVec2 %cell, 0
  %ny = extractvalue %struct.LmlIVec2 %cell, 1
  store i32 %nx, ptr %out_x, align 4
  store i32 %ny, ptr %out_y, align 4
  ret void
}
