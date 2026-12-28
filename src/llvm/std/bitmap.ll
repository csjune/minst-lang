%struct.LmlBakedGlyph = type { i32, i8, i8, i8, i8, i8, i8, i16, i32 }
%struct.LmlBitmap = type { ptr, ptr, ptr, ptr }
@.glyph = private constant %struct.LmlBakedGlyph { i32 0, i8 8, i8 8, i8 0, i8 0, i8 8, i8 0, i16 0, i32 0 }
@.one_glyph = private constant i32 1
declare i32 @lml_bitmap_draw(ptr, i32, ptr, i32, i32, i32, i32) nounwind

define internal void @__minst_draw_glyph(ptr %list, i32 %width, i32 %height, i32 %x, i32 %y, %MinstList %bits, i32 %scale, i32 %rgb) nounwind {
entry:
  %frame = alloca %struct.LmlFrameBuffer, align 8
  %table = alloca %struct.LmlBitmap, align 8
  call void @__minst_borrow_frame(ptr %frame, ptr %list, i32 %width, i32 %height)
  %data = extractvalue %MinstList %bits, 0
  %desc = insertvalue %struct.LmlBitmap { ptr @.glyph, ptr @.one_glyph, ptr @.glyph, ptr null }, ptr %data, 3
  store %struct.LmlBitmap %desc, ptr %table, align 8
  %advance = call i32 @lml_bitmap_draw(ptr %table, i32 %scale, ptr %frame, i32 %x, i32 %y, i32 0, i32 %rgb)
  ret void
}
