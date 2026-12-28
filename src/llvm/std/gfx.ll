%struct.LmlClipRect = type { i32, i32, i32, i32 }
%struct.LmlFrameBuffer = type { i32, i32, ptr, i32, %struct.LmlClipRect }
declare void @lml_fb_fill_rect(ptr, i32, i32, i32, i32, i32) nounwind

define internal void @__minst_borrow_frame(ptr %frame, ptr %list, i32 %width, i32 %height) nounwind {
entry:
  %data = load ptr, ptr %list, align 8
  %size = mul i32 %width, %height
  %c0 = insertvalue %struct.LmlClipRect zeroinitializer, i32 %width, 2
  %clip = insertvalue %struct.LmlClipRect %c0, i32 %height, 3
  %f0 = insertvalue %struct.LmlFrameBuffer poison, i32 %width, 0
  %f1 = insertvalue %struct.LmlFrameBuffer %f0, i32 %height, 1
  %f2 = insertvalue %struct.LmlFrameBuffer %f1, ptr %data, 2
  %f3 = insertvalue %struct.LmlFrameBuffer %f2, i32 %size, 3
  %fb = insertvalue %struct.LmlFrameBuffer %f3, %struct.LmlClipRect %clip, 4
  store %struct.LmlFrameBuffer %fb, ptr %frame, align 8
  ret void
}

define internal void @__minst_fill_rect(ptr %list, i32 %width, i32 %height, i32 %x, i32 %y, i32 %w, i32 %h, i32 %rgb) nounwind {
entry:
  %frame = alloca %struct.LmlFrameBuffer, align 8
  call void @__minst_borrow_frame(ptr %frame, ptr %list, i32 %width, i32 %height)
  call void @lml_fb_fill_rect(ptr %frame, i32 %x, i32 %y, i32 %w, i32 %h, i32 %rgb)
  ret void
}
