//! 画面を出さずに台本どおりに操作し、見た目を画像に残す。使い方は`scripts/stage.ps1`。
//!
//! 画面が消えていても、本人がPCを使っていても確かめられる。描画スレッドとPDFiumは本物を使い、
//! GPUの代わりに、eguiが出す三角形を自分で塗る。

use std::{
    collections::HashMap,
    env, fs,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Color32, ColorImage, Event, FullOutput, Key, Modifiers, MouseWheelSource, MouseWheelUnit,
    OutputCommand, PointerButton, Pos2, RawInput, Rect, TextureId, TouchPhase, Vec2, ViewportId,
    epaint::{ClippedPrimitive, ClippedShape, ImageData, Mesh, Primitive, Vertex},
};

use crate::{
    WHEEL_STEP,
    history::{self, History},
    prepare,
    renderer::{Renderer, Repaint},
    sidebar::Sidebar,
    wheel::Wheel,
    workspace::Workspace,
};

const FRAME: Duration = Duration::from_micros(16_667);
/// 動きを写すときの、画像と画像の間。
const FILM_FRAME: Duration = Duration::from_millis(66);

/// 後で塗るために取っておく、1枚分の画面。
struct Still {
    time: Duration,
    pointer: Pos2,
    /// ボタンと`Ctrl`を押しているか。
    pressed: bool,
    ctrl: bool,
    shapes: Vec<ClippedShape>,
    textures: HashMap<TextureId, Arc<ColorImage>>,
}

struct Stage {
    ctx: egui::Context,
    workspace: Workspace,
    wheel: Wheel,
    /// 画面の大きさ（物理ピクセル）と、1ポイントのピクセル数。
    size: Vec2,
    scale: f32,
    start: Instant,
    pointer: Pos2,
    modifiers: Modifiers,
    /// 次に描き直す時刻。何も頼まれていなければ`None`。
    due: Arc<Mutex<Option<Instant>>>,
    textures: HashMap<TextureId, Arc<ColorImage>>,
    /// 今のフレームを塗り終えたら捨てる画像。
    freed: Vec<TextureId>,
    shapes: Vec<ClippedShape>,
    /// 1フレームの計算にかかった時間。
    spent: Vec<Duration>,
    pressed: bool,
    /// 動きを写している間の画面。写していなければ`None`。
    film: Option<Vec<Still>>,
}

impl Stage {
    fn new(size: Vec2, scale: f32) -> Self {
        let ctx = egui::Context::default();
        prepare(&ctx);
        let repaint = Repaint::default();
        let on_event = repaint.clone();
        let renderer = Renderer::new(move || on_event.request());
        let on_check = repaint.clone();
        let history = history::folder().map_or_else(History::default, |f| History::load(&f));
        let workspace = Workspace::new(renderer, history, Sidebar::new(move || on_check.request()));
        let due = Arc::new(Mutex::new(Some(Instant::now())));
        let next = Arc::clone(&due);
        ctx.set_request_repaint_callback(move |info| {
            let at = Instant::now() + info.delay.min(Duration::from_secs(3600));
            let mut next = next.lock().unwrap();
            *next = Some(next.map_or(at, |old| old.min(at)));
        });
        repaint.attach(ctx.clone());
        Self {
            ctx,
            workspace,
            wheel: Wheel::default(),
            size,
            scale,
            start: Instant::now(),
            pointer: Pos2::ZERO,
            modifiers: Modifiers::NONE,
            due,
            textures: HashMap::new(),
            freed: Vec::new(),
            shapes: Vec::new(),
            spent: Vec::new(),
            pressed: false,
            film: None,
        }
    }

    /// 塗るのは時間がかかり、動きが飛ぶので、写し終えてから塗る。
    fn film(&mut self) {
        let (time, pointer) = (self.start.elapsed(), self.pointer * self.scale);
        let Some(film) = &mut self.film else {
            return;
        };
        if film
            .last()
            .is_none_or(|last| time - last.time >= FILM_FRAME)
        {
            film.push(Still {
                time,
                pointer,
                pressed: self.pressed,
                ctrl: self.modifiers.ctrl,
                shapes: self.shapes.clone(),
                textures: self.textures.clone(),
            });
        }
    }

    /// 写した動きを、番号の付いた画像と、時刻（ミリ秒）とポインターの一覧にする。
    fn develop(&mut self, name: &str, out: &Path) {
        let mut list = String::new();
        for (index, still) in self.film.take().into_iter().flatten().enumerate() {
            let image = self.paint(still.shapes, &still.textures);
            let file = format!("{name}-{index:03}.bmp");
            fs::write(out.join(&file), bmp(&image)).unwrap();
            let Pos2 { x, y } = still.pointer;
            let (pressed, ctrl) = (u8::from(still.pressed), u8::from(still.ctrl));
            list += &format!(
                "{file} {} {x} {y} {pressed} {ctrl}\n",
                still.time.as_millis()
            );
        }
        fs::write(out.join(name).with_extension("txt"), list).unwrap();
    }

    fn frame(&mut self, mut events: Vec<Event>, modifiers: Modifiers) {
        let began = Instant::now();
        *self.due.lock().unwrap() = None;
        if std::mem::replace(&mut self.modifiers, modifiers) != modifiers {
            events.insert(0, Event::ModifiersChanged(modifiers));
        }
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size / self.scale)),
            time: Some(self.start.elapsed().as_secs_f64()),
            events,
            focused: true,
            max_texture_side: Some(16384),
            ..Default::default()
        };
        let viewport = input.viewports.entry(ViewportId::ROOT).or_default();
        viewport.native_pixels_per_point = Some(self.scale);
        if self.wheel.apply(&self.ctx, &mut input, WHEEL_STEP) {
            self.ctx.request_repaint();
        }
        let workspace = &mut self.workspace;
        workspace.filter_autoscroll_click(&self.ctx, &mut input);
        let output = self.ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| workspace.show(ui));
        });
        self.take(output);
        self.spent.push(began.elapsed());
        self.film();
        thread::sleep(FRAME.saturating_sub(began.elapsed()));
    }

    fn take(&mut self, mut output: FullOutput) {
        for command in &output.platform_output.commands {
            if let OutputCommand::CopyText(text) = command {
                println!("コピー: {text}");
            }
        }
        for id in self.freed.drain(..) {
            self.textures.remove(&id);
        }
        for (id, deltas) in std::mem::take(&mut output.textures_delta.set) {
            for delta in deltas {
                let ImageData::Color(image) = delta.image;
                let Some([left, top]) = delta.pos else {
                    self.textures.insert(id, image);
                    continue;
                };
                let whole = Arc::make_mut(self.textures.get_mut(&id).unwrap());
                for (row, pixels) in image.pixels().chunks(image.width()).enumerate() {
                    let start = (top + row) * whole.width() + left;
                    whole.pixels_mut()[start..start + pixels.len()].copy_from_slice(pixels);
                }
            }
        }
        self.freed.extend(output.textures_delta.free.drain());
        self.shapes = output.shapes;
    }

    /// 本物のウィンドウと同じように、頼まれたときだけ描き直しながら待つ。
    fn wait(&mut self, length: Duration) {
        let end = Instant::now() + length;
        while Instant::now() < end {
            let due = *self.due.lock().unwrap();
            // 写している間は、動きがなくても間の時間を残す。
            if self.film.is_some() || due.is_some_and(|due| due <= Instant::now()) {
                self.frame(Vec::new(), self.modifiers);
            } else {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn move_to(&mut self, pos: Pos2, modifiers: Modifiers) {
        self.pointer = pos / self.scale;
        self.frame(vec![Event::PointerMoved(self.pointer)], modifiers);
    }

    /// 人が動かすときのように、始めと終わりをゆっくりにして動かす。
    fn glide(&mut self, to: Pos2, length: Duration, modifiers: Modifiers) {
        let (from, start) = (self.pointer * self.scale, Instant::now());
        loop {
            let part = (start.elapsed().as_secs_f32() / length.as_secs_f32()).min(1.0);
            let eased = part * part * (3.0 - 2.0 * part);
            self.move_to(from + (to - from) * eased, modifiers);
            if part >= 1.0 {
                break;
            }
        }
    }

    fn button(&mut self, button: PointerButton, pressed: bool, modifiers: Modifiers) {
        self.pressed = pressed;
        let event = Event::PointerButton {
            pos: self.pointer,
            button,
            pressed,
            modifiers,
        };
        self.frame(vec![event], modifiers);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            let event = Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            };
            let mut events = vec![event];
            // 本物のウィンドウでは、これらの組み合わせは別の出来事として届く。
            let extra = match key {
                Key::C if modifiers.command_only() => Some(Event::Copy),
                Key::X if modifiers.command_only() => Some(Event::Cut),
                _ => None,
            };
            events.extend(extra.filter(|_| pressed));
            self.frame(events, modifiers);
        }
    }

    fn wheel(&mut self, pos: Pos2, notches: f32, modifiers: Modifiers) {
        self.move_to(pos, modifiers);
        let event = Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: Vec2::new(0.0, notches),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers,
        };
        self.frame(vec![event], modifiers);
    }

    fn shot(&self) -> ColorImage {
        self.paint(self.shapes.clone(), &self.textures)
    }

    fn paint(
        &self,
        shapes: Vec<ClippedShape>,
        textures: &HashMap<TextureId, Arc<ColorImage>>,
    ) -> ColorImage {
        let mut canvas = Canvas::new([self.size.x as usize, self.size.y as usize]);
        for primitive in self.ctx.tessellate(shapes, self.scale) {
            canvas.paint(&primitive, textures, self.scale);
        }
        canvas.0
    }

    /// 台本の1行を実行する。
    fn act(&mut self, line: &str, out: &Path) {
        let (name, rest) = line.split_once(' ').unwrap_or((line, ""));
        let words: Vec<_> = rest.split_whitespace().collect();
        let number = |index: usize| words[index].parse::<f32>().unwrap();
        let pos = |index| Pos2::new(number(index), number(index + 1));
        let has = |word| words.contains(&word);
        let modifiers = Modifiers {
            alt: has("alt"),
            ctrl: has("ctrl"),
            shift: has("shift"),
            command: has("ctrl"),
            mac_cmd: false,
        };
        let button = if has("right") {
            PointerButton::Secondary
        } else if has("middle") {
            PointerButton::Middle
        } else {
            PointerButton::Primary
        };
        // 前の命令で押したキーは、もう離している。
        if self.modifiers != Modifiers::NONE && modifiers != self.modifiers {
            self.frame(Vec::new(), Modifiers::NONE);
        }
        match name {
            "open" => self.workspace.open(Path::new(rest)),
            "restore" => self.workspace.restore(),
            "size" => self.size = pos(0).to_vec2(),
            "move" => self.move_to(pos(0), modifiers),
            "glide" => {
                let length = Duration::from_millis(number(2) as u64);
                self.glide(pos(0), length, modifiers);
            }
            "press" => self.button(button, true, modifiers),
            "release" => self.button(button, false, modifiers),
            "film" => self.film = Some(Vec::new()),
            "cut" => self.develop(rest, out),
            "click" => {
                self.move_to(pos(0), modifiers);
                // 人が押すときと同じように、リンクを読み終えるくらいの間を空ける。
                self.wait(Duration::from_millis(100));
                for _ in 0..if has("double") { 2 } else { 1 } {
                    self.button(button, true, modifiers);
                    self.button(button, false, modifiers);
                }
            }
            "drag" => {
                let (from, to) = (pos(0), pos(2));
                self.move_to(from, modifiers);
                self.button(button, true, modifiers);
                for step in 1..=8 {
                    self.move_to(from + (to - from) * (step as f32 / 8.0), modifiers);
                }
                self.button(button, false, modifiers);
            }
            "wheel" => self.wheel(pos(0), number(2), modifiers),
            "key" => self.key(Key::from_name(words[0]).unwrap(), modifiers),
            "text" => self.frame(vec![Event::Text(rest.to_owned())], modifiers),
            "wait" => self.wait(Duration::from_millis(number(0) as u64)),
            "shot" => {
                let mut image = self.shot();
                if words.len() == 5 {
                    let size = Vec2::new(number(3), number(4));
                    image = image.region(&Rect::from_min_size(pos(1), size), None);
                }
                fs::write(out.join(words[0]).with_extension("bmp"), bmp(&image)).unwrap();
            }
            "time" => {
                let all = std::mem::take(&mut self.spent);
                let total: Duration = all.iter().sum();
                let most = all.iter().max().copied().unwrap_or_default();
                println!(
                    "{rest}: {}フレーム、平均 {:.2} ms、最大 {:.2} ms",
                    all.len(),
                    total.as_secs_f64() * 1000.0 / all.len().max(1) as f64,
                    most.as_secs_f64() * 1000.0
                );
            }
            _ => panic!("知らない命令: {line}"),
        }
    }
}

/// 塗る先の画像。
struct Canvas(ColorImage);

impl Canvas {
    fn new(size: [usize; 2]) -> Self {
        Self(ColorImage::filled(size, Color32::BLACK))
    }

    fn paint(
        &mut self,
        primitive: &ClippedPrimitive,
        textures: &HashMap<TextureId, Arc<ColorImage>>,
        scale: f32,
    ) {
        let Primitive::Mesh(mesh) = &primitive.primitive else {
            return;
        };
        let [width, height] = self.0.resolution();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width as f32, height as f32));
        let clip = (primitive.clip_rect * scale).round().intersect(screen);
        if clip.is_positive() {
            let texture = &textures[&mesh.texture_id];
            self.triangles(mesh, texture, clip, scale);
        }
    }

    fn triangles(&mut self, mesh: &Mesh, texture: &ColorImage, clip: Rect, scale: f32) {
        /// 隣り合う三角形の境目を、二度塗りも塗り残しもしないように、座標を整数にそろえる細かさ。
        const FINE: f32 = 256.0;
        type Point = (i64, i64);
        let point = |vertex: &Vertex| -> Point {
            let fine = |value: f32| (value * scale * FINE).round() as i64;
            (fine(vertex.pos.x), fine(vertex.pos.y))
        };
        // 正なら、辺の内側にある。
        let side =
            |a: Point, b: Point, p: Point| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
        let clip = [clip.min.x, clip.min.y, clip.max.x, clip.max.y].map(|edge| edge as i64);
        for corners in mesh.indices.as_chunks::<3>().0 {
            let mut corners = [0, 1, 2].map(|i| &mesh.vertices[corners[i] as usize]);
            let mut points = corners.map(point);
            let mut whole = side(points[0], points[1], points[2]);
            if whole == 0 {
                continue;
            }
            if whole < 0 {
                corners.swap(1, 2);
                points.swap(1, 2);
                whole = -whole;
            }
            let [a, b, c] = points;
            let edges = [(b, c), (c, a), (a, b)];
            // 境目の上の点は、上の辺と左の辺の側だけが塗る。
            let owns = edges.map(|(a, b)| b.1 < a.1 || (b.1 == a.1 && b.0 > a.0));
            let range = |values: [i64; 3], low: i64, high: i64| {
                let fine = FINE as i64;
                let min = values.iter().min().unwrap().div_euclid(fine);
                let max = values.iter().max().unwrap().div_euclid(fine) + 1;
                min.max(low)..max.min(high)
            };
            for y in range(points.map(|p| p.1), clip[1], clip[3]) {
                for x in range(points.map(|p| p.0), clip[0], clip[2]) {
                    let half = FINE as i64 / 2;
                    let at = (x * FINE as i64 + half, y * FINE as i64 + half);
                    let sides = edges.map(|(a, b)| side(a, b, at));
                    if (0..3).any(|i| sides[i] < 0 || (sides[i] == 0 && !owns[i])) {
                        continue;
                    }
                    let part = sides.map(|side| side as f32 / whole as f32);
                    let mix = |value: fn(&Vertex) -> f32| -> f32 {
                        (0..3).map(|i| value(corners[i]) * part[i]).sum()
                    };
                    let tint = [
                        mix(|v| f32::from(v.color.r())),
                        mix(|v| f32::from(v.color.g())),
                        mix(|v| f32::from(v.color.b())),
                        mix(|v| f32::from(v.color.a())),
                    ];
                    let texel = sample(texture, mix(|v| v.uv.x), mix(|v| v.uv.y));
                    self.blend(x as usize, y as usize, tint, texel);
                }
            }
        }
    }

    fn blend(&mut self, x: usize, y: usize, tint: [f32; 4], texel: [f32; 4]) {
        let [width, _] = self.0.resolution();
        let pixel = &mut self.0.pixels_mut()[y * width + x];
        let new: [f32; 4] = std::array::from_fn(|i| tint[i] * texel[i] / 255.0);
        let old = pixel.to_array();
        let color = |i: usize| {
            let value = new[i] + f32::from(old[i]) * (1.0 - new[3] / 255.0);
            value.round().clamp(0.0, 255.0) as u8
        };
        *pixel = Color32::from_rgb(color(0), color(1), color(2));
    }
}

/// 周りの4点をならした色（0〜255）。
fn sample(texture: &ColorImage, u: f32, v: f32) -> [f32; 4] {
    let [width, height] = texture.resolution();
    let (x, y) = (u * width as f32 - 0.5, v * height as f32 - 0.5);
    let (left, top) = (x.floor(), y.floor());
    let (across, down) = (x - left, y - top);
    let at = |x: f32, y: f32| {
        let x = (x.max(0.0) as usize).min(width - 1);
        let y = (y.max(0.0) as usize).min(height - 1);
        texture.pixels()[y * width + x].to_array().map(f32::from)
    };
    let corners = [
        (at(left, top), (1.0 - across) * (1.0 - down)),
        (at(left + 1.0, top), across * (1.0 - down)),
        (at(left, top + 1.0), (1.0 - across) * down),
        (at(left + 1.0, top + 1.0), across * down),
    ];
    std::array::from_fn(|i| corners.iter().map(|(color, part)| color[i] * part).sum())
}

/// 圧縮しない画像ファイル。
fn bmp(image: &ColorImage) -> Vec<u8> {
    let [width, height] = image.resolution().map(|side| side as i32);
    let mut file = b"BM".to_vec();
    let length = 54 + width * height * 4;
    for value in [
        length,
        0,
        54,
        40,
        width,
        -height,
        32 << 16 | 1,
        0,
        0,
        0,
        0,
        0,
        0,
    ] {
        file.extend(value.to_le_bytes());
    }
    for pixel in image.pixels() {
        file.extend([pixel.b(), pixel.g(), pixel.r(), 0xFF]);
    }
    file
}

#[test]
#[ignore = "台本が要る。`scripts/stage.ps1`から使う"]
fn 台本どおりに操作して写す() {
    let read = |name| env::var(name).unwrap_or_else(|_| panic!("{name}がない"));
    let script = fs::read_to_string(read("STAGE_SCRIPT")).unwrap();
    let out = read("STAGE_OUT");
    let dll = env::current_exe().unwrap().with_file_name("pdfium.dll");
    if !dll.exists() {
        fs::copy(".deps/pdfium/bin/pdfium.dll", dll).unwrap();
    }
    let mut stage = Stage::new(Vec2::new(1920.0, 1111.0), 1.25);
    let lines = script.lines().map(str::trim);
    for line in lines.filter(|line| !line.is_empty() && !line.starts_with('#')) {
        stage.act(line, Path::new(&out));
    }
    stage.workspace.finish();
}

#[test]
fn 隣り合う三角形は隙間も重なりもなく塗る() {
    let mut mesh = Mesh::default();
    let color = Color32::from_rgba_premultiplied(100, 0, 0, 100);
    // 半端な位置で分かれた、透ける四角形。
    mesh.add_colored_rect(
        Rect::from_min_max(Pos2::new(1.0, 1.0), Pos2::new(5.3, 9.0)),
        color,
    );
    mesh.add_colored_rect(
        Rect::from_min_max(Pos2::new(5.3, 1.0), Pos2::new(9.0, 9.0)),
        color,
    );
    let primitive = ClippedPrimitive {
        clip_rect: Rect::EVERYTHING,
        primitive: Primitive::Mesh(mesh),
    };
    let white = ColorImage::filled([1, 1], Color32::WHITE);
    let textures = HashMap::from([(TextureId::default(), Arc::new(white))]);
    let mut canvas = Canvas::new([10, 10]);
    canvas.paint(&primitive, &textures, 1.0);
    for (index, pixel) in canvas.0.pixels().iter().enumerate() {
        let inside = (1..9).contains(&(index % 10)) && (1..9).contains(&(index / 10));
        let expected = if inside { 100 } else { 0 };
        assert_eq!(pixel.r(), expected, "{index}");
    }
}
