//! X11-only launcher window hints, focus and placement. Wayland stays under compositor control.
use std::ffi::{c_char,c_int,c_long,c_uchar,c_ulong,c_void};
use gtk4::{self as gtk,prelude::*};
type Display=*mut c_void;
#[repr(C)]
struct Message{kind:c_int,serial:c_ulong,send_event:c_int,display:Display,window:c_ulong,message_type:c_ulong,format:c_int,data:[c_long;5]}
#[repr(C)]
union Event{message:std::mem::ManuallyDrop<Message>,pad:[c_long;24]}
struct Connection{library:*mut c_void,gtk_library:*mut c_void,display:Display,window:c_ulong,
 root:unsafe extern "C" fn(Display)->c_ulong,close:unsafe extern "C" fn(Display)->c_int,
 atom:unsafe extern "C" fn(Display,*const c_char,c_int)->c_ulong,
 change:unsafe extern "C" fn(Display,c_ulong,c_ulong,c_ulong,c_int,c_int,*const c_uchar,c_int)->c_int,
 send:unsafe extern "C" fn(Display,c_ulong,c_int,c_long,*mut Event)->c_int,
 sync:unsafe extern "C" fn(Display,c_int)->c_int,
 move_window:unsafe extern "C" fn(Display,c_ulong,c_int,c_int)->c_int,
 pointer:unsafe extern "C" fn(Display,c_ulong,*mut c_ulong,*mut c_ulong,*mut c_int,*mut c_int,*mut c_int,*mut c_int,*mut u32)->c_int,
 skip_taskbar:unsafe extern "C" fn(*mut c_void,c_int),skip_pager:unsafe extern "C" fn(*mut c_void,c_int),
}
impl Connection{
 fn open(window:&impl IsA<gtk::Window>)->Option<Self>{
  let surface=window.as_ref().surface()?;
  if !surface.display().type_().name().contains("X11"){return None;}
  unsafe{
   let library=libc::dlopen(c"libX11.so.6".as_ptr(),libc::RTLD_NOW|libc::RTLD_LOCAL);
   let gtk_library=libc::dlopen(c"libgtk-4.so.1".as_ptr(),libc::RTLD_NOW|libc::RTLD_LOCAL);
   if library.is_null()||gtk_library.is_null(){if !library.is_null(){libc::dlclose(library);}if !gtk_library.is_null(){libc::dlclose(gtk_library);}return None;}
   macro_rules! symbol{($lib:expr,$name:literal)=>{{let value=libc::dlsym($lib,concat!($name,"\0").as_ptr().cast());if value.is_null(){libc::dlclose(library);libc::dlclose(gtk_library);return None;}std::mem::transmute_copy(&value)}};}
   let open:unsafe extern "C" fn(*const c_char)->Display=symbol!(library,"XOpenDisplay");
   let xid:unsafe extern "C" fn(*mut c_void)->c_ulong=symbol!(gtk_library,"gdk_x11_surface_get_xid");
   let close= symbol!(library,"XCloseDisplay");
   let root=symbol!(library,"XDefaultRootWindow");let atom=symbol!(library,"XInternAtom");
   let change=symbol!(library,"XChangeProperty");let send=symbol!(library,"XSendEvent");let sync=symbol!(library,"XSync");
   let move_window=symbol!(library,"XMoveWindow");let pointer=symbol!(library,"XQueryPointer");
   let skip_taskbar=symbol!(gtk_library,"gdk_x11_surface_set_skip_taskbar_hint");let skip_pager=symbol!(gtk_library,"gdk_x11_surface_set_skip_pager_hint");
   let display=open(std::ptr::null());if display.is_null(){libc::dlclose(library);libc::dlclose(gtk_library);return None;}
   Some(Self{library,gtk_library,display,window:xid(surface.as_ptr().cast()),root,close,atom,change,send,sync,move_window,pointer,skip_taskbar,skip_pager})
  }
 }
 fn atom(&self,name:&std::ffi::CStr)->c_ulong{unsafe{(self.atom)(self.display,name.as_ptr(),0)}}
 fn message(&self,name:&std::ffi::CStr,data:[c_long;5]){unsafe{
  let mut event=Event{message:std::mem::ManuallyDrop::new(Message{kind:33,serial:0,send_event:1,display:self.display,window:self.window,message_type:self.atom(name),format:32,data})};
  (self.send)(self.display,(self.root)(self.display),0,(1<<20)|(1<<19),&mut event);(self.sync)(self.display,0);
 }}
}
impl Drop for Connection{fn drop(&mut self){unsafe{(self.close)(self.display);libc::dlclose(self.library);libc::dlclose(self.gtk_library);}}}
/// Configure only Snapx's own, newly realized X11 window, before it is mapped.
pub fn configure(window:&impl IsA<gtk::Window>){
 let Some(connection)=Connection::open(window)else{return};let Some(surface)=window.as_ref().surface()else{return};
 unsafe{
  (connection.skip_taskbar)(surface.as_ptr().cast(),1);(connection.skip_pager)(surface.as_ptr().cast(),1);
  let states=[connection.atom(c"_NET_WM_STATE_ABOVE"),connection.atom(c"_NET_WM_STATE_SKIP_TASKBAR"),connection.atom(c"_NET_WM_STATE_SKIP_PAGER")];
  (connection.change)(connection.display,connection.window,connection.atom(c"_NET_WM_STATE"),4,32,0,states.as_ptr().cast(),states.len()as c_int);
  (connection.sync)(connection.display,0);
 }
}
fn position(area: gtk::gdk::Rectangle, width: i32, height: i32) -> (i32, i32) {
    let left = (area.width() - width).max(0) / 2;
    let preferred_top = (f64::from(area.height()) * 0.16) as i32;
    let top = preferred_top.min((area.height() - height).max(0));
    (area.x() + left, area.y() + top)
}
/// A user-triggered activation uses the pager source in EWMH, avoiding focus-stealing rejection.
pub fn present(window:&impl IsA<gtk::Window>,timestamp:u32){
 let Some(connection)=Connection::open(window)else{return};let window=window.as_ref();
 connection.message(c"_NET_WM_STATE",[1,connection.atom(c"_NET_WM_STATE_ABOVE")as c_long,0,1,0]);
 connection.message(c"_NET_ACTIVE_WINDOW",[2,timestamp as c_long,0,0,0]);
 let Some(display)=gtk::gdk::Display::default()else{return};
 let(mut root,mut child,mut x,mut y,mut wx,mut wy,mut mask)=(0,0,0,0,0,0,0);
 let found=unsafe{(connection.pointer)(connection.display,(connection.root)(connection.display),&mut root,&mut child,&mut x,&mut y,&mut wx,&mut wy,&mut mask)}!=0;
 let monitors=display.monitors();let areas:Vec<_>=(0..monitors.n_items()).filter_map(|index|monitors.item(index)?.downcast::<gtk::gdk::Monitor>().ok().map(|monitor|monitor.geometry())).collect();
 let area=areas.iter().find(|area|found&&x>=area.x()&&y>=area.y()&&x<area.x()+area.width()&&y<area.y()+area.height()).or_else(||areas.first());
 if let Some(area) = area {
  let width = window.width().max(window.default_width());
  let height = window.height().max(window.default_height());
  let (left, top) = position(*area, width, height);
  unsafe {
   (connection.move_window)(connection.display, connection.window, left, top);
   (connection.sync)(connection.display, 0);
  }
 }
}
#[cfg(test)]mod tests{
 use super::*;
 #[test]
 fn placement_centers_the_launcher_and_keeps_compact_actions_on_screen() {
    assert_eq!(position(gtk::gdk::Rectangle::new(1000, 100, 1920, 1080), 900, 580), (1510, 272));
    assert_eq!(position(gtk::gdk::Rectangle::new(0, 0, 640, 480), 620, 460), (10, 20));
 }
 #[test]#[ignore="requires a graphical GTK session"]
 fn own_x11_window_receives_launcher_hints_without_wm_configuration(){
  assert_eq!(std::env::var("GDK_BACKEND").as_deref(),Ok("x11"));gtk::init().unwrap();
  let window=gtk::Window::builder().title("Snapx X11 parity fixture").default_width(300).default_height(150).build();gtk::prelude::WidgetExt::realize(&window);configure(&window);
  let connection=Connection::open(&window).unwrap();unsafe{
   type Read=unsafe extern "C" fn(Display,c_ulong,c_ulong,c_long,c_long,c_int,c_ulong,*mut c_ulong,*mut c_int,*mut c_ulong,*mut c_ulong,*mut *mut c_uchar)->c_int;
   let pointer=libc::dlsym(connection.library,c"XGetWindowProperty".as_ptr());assert!(!pointer.is_null());let read:Read=std::mem::transmute_copy(&pointer);
   let(mut kind,mut format,mut count,mut remaining,mut data)=(0,0,0,0,std::ptr::null_mut());
   assert_eq!(read(connection.display,connection.window,connection.atom(c"_NET_WM_STATE"),0,32,0,4,&mut kind,&mut format,&mut count,&mut remaining,&mut data),0);
   assert_eq!(format,32);assert_eq!(count,3);let states=std::slice::from_raw_parts(data.cast::<c_ulong>(),count as usize);
   for atom in [c"_NET_WM_STATE_ABOVE",c"_NET_WM_STATE_SKIP_TASKBAR",c"_NET_WM_STATE_SKIP_PAGER"]{assert!(states.contains(&connection.atom(atom)));}
   let free:unsafe extern "C" fn(*mut c_void)->c_int=std::mem::transmute_copy(&libc::dlsym(connection.library,c"XFree".as_ptr()));free(data.cast());
  }
  present(&window,42);window.close();
 }
}
