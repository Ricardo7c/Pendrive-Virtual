use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
};

enum AppMessage {
    Status(String),
    Error(String),
    ListUpdated(Vec<PathBuf>),
    Canceled,   
}

// ==========================================
// Execução Privilegiada via Polkit (pkexec)
// ==========================================

fn executar_comando_root(script_inline: &str) -> Result<(), String> {
    let status = Command::new("pkexec")
        .args(["sh", "-c", script_inline])
        .status()
        .map_err(|e| format!("Falha ao invocar pkexec: {e}"))?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("Operação cancelada ou falhou (código: {status})"))
    }
}

/// Cria e formata uma imagem EXT4 no caminho e tamanho especificados
fn criar_imagem_ext4(caminho: &PathBuf, tamanho: &str) -> Result<(), String> {
    let caminho_str = caminho.to_string_lossy();
    let cmd = format!(
        r#"
        fallocate -l "{tamanho}" "{caminho_str}" || exit 1
        mkfs.ext4 -F "{caminho_str}" || exit 1
        "#
    );
    executar_comando_root(&cmd)
}

/// Lê o estado atual do Gadget em ConfigFS para checar quais LUNs estão conectadas
fn detectar_imagens_montadas() -> Vec<PathBuf> {
    let mut imagens = Vec::new();
    let funcs_path = Path::new("/sys/kernel/config/usb_gadget/pendrive/functions/mass_storage.usb0");

    if funcs_path.exists() {
        if let Ok(entries) = fs::read_dir(funcs_path) {
            let mut luns: Vec<_> = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().starts_with("lun."))
                .collect();

            // Ordena as LUNs numericamente (lun.0, lun.1, etc.)
            luns.sort_by_key(|e| {
                e.file_name()
                    .to_string_lossy()
                    .trim_start_matches("lun.")
                    .parse::<usize>()
                    .unwrap_or(0)
            });

            for lun in luns {
                let file_path = lun.path().join("file");
                if let Ok(content) = fs::read_to_string(file_path) {
                    let img_path_str = content.trim();
                    if !img_path_str.is_empty() {
                        let path = PathBuf::from(img_path_str);
                        if path.exists() {
                            imagens.push(path);
                        }
                    }
                }
            }
        }
    }

    imagens
}

/// Trunca uma string para um tamanho máximo de caracteres adicionando reticências
fn truncar_nome(nome: &str, max_len: usize) -> String {
    let mut chars = nome.chars();
    let truncated: String = chars.by_ref().take(max_len).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

/// Reconstrói o gadget USB com todas as imagens presentes na lista
fn sincronizar_gadget(imagens: &[PathBuf]) -> Result<(), String> {
    if imagens.is_empty() {
        return desmontar_tudo();
    }

    // Valida e resolve todos os caminhos antes
    let mut resolved_paths = Vec::new();
    for img in imagens {
        let canonical = img
            .canonicalize()
            .map_err(|e| format!("Erro no arquivo '{}': {e}", img.display()))?;
        resolved_paths.push(canonical.to_string_lossy().to_string());
    }

    // Gera os comandos de criação de cada LUN
    let mut luns_script = String::new();
    for (i, path) in resolved_paths.iter().enumerate() {
        luns_script.push_str(&format!(
            r#"
            mkdir -p "$GADGET/functions/mass_storage.usb0/lun.{i}"
            echo 0 > "$GADGET/functions/mass_storage.usb0/lun.{i}/ro"
            echo 1 > "$GADGET/functions/mass_storage.usb0/lun.{i}/removable"
            echo "{path}" > "$GADGET/functions/mass_storage.usb0/lun.{i}/file"
            "#
        ));
    }

    let cmd = format!(
        r#"
        modprobe dummy_hcd && modprobe libcomposite || exit 1
        if ! mountpoint -q /sys/kernel/config; then
            mount -t configfs none /sys/kernel/config
        fi

        GADGET="/sys/kernel/config/usb_gadget/pendrive"

        # 1. Desmonta completamente a configuração anterior para forçar o host a reler os descritores
        if [ -d "$GADGET" ]; then
            [ -e "$GADGET/UDC" ] && echo "" > "$GADGET/UDC"
            [ -L "$GADGET/configs/c.1/mass_storage.usb0" ] && rm -f "$GADGET/configs/c.1/mass_storage.usb0"
            rmdir "$GADGET/functions/mass_storage.usb0/lun."* 2>/dev/null || true
            rmdir "$GADGET/functions/mass_storage.usb0" 2>/dev/null || true
            rmdir "$GADGET/configs/c.1/strings/0x409" 2>/dev/null || true
            rmdir "$GADGET/configs/c.1" 2>/dev/null || true
            rmdir "$GADGET/strings/0x409" 2>/dev/null || true
            rmdir "$GADGET" 2>/dev/null || true
        fi

        # 2. Cria a estrutura do Gadget
        mkdir -p "$GADGET/strings/0x409"
        echo 0x1d6b > "$GADGET/idVendor"
        echo 0x0104 > "$GADGET/idProduct"
        echo 1234567890 > "$GADGET/strings/0x409/serialnumber"
        echo "Virtual USB" > "$GADGET/strings/0x409/manufacturer"
        echo "Virtual Multi-Drive" > "$GADGET/strings/0x409/product"

        mkdir -p "$GADGET/functions/mass_storage.usb0"

        # 3. Injeta todas as LUNs juntas
        {luns_script}

        mkdir -p "$GADGET/configs/c.1/strings/0x409"
        echo "Mass Storage Configuration" > "$GADGET/configs/c.1/strings/0x409/configuration"
        ln -s "$GADGET/functions/mass_storage.usb0" "$GADGET/configs/c.1/mass_storage.usb0"

        # 4. Conecta o dispositivo USB com todas as unidades declaradas
        echo dummy_udc.0 > "$GADGET/UDC"
        "#
    );

    executar_comando_root(&cmd)
}

fn desmontar_tudo() -> Result<(), String> {
    let cmd = r#"
        GADGET="/sys/kernel/config/usb_gadget/pendrive"
        if [ -d "$GADGET" ]; then
            [ -e "$GADGET/UDC" ] && echo "" > "$GADGET/UDC"
            [ -L "$GADGET/configs/c.1/mass_storage.usb0" ] && rm -f "$GADGET/configs/c.1/mass_storage.usb0"
            rmdir "$GADGET/functions/mass_storage.usb0/lun."* 2>/dev/null || true
            rmdir "$GADGET/functions/mass_storage.usb0" 2>/dev/null || true
            rmdir "$GADGET/configs/c.1/strings/0x409" 2>/dev/null || true
            rmdir "$GADGET/configs/c.1" 2>/dev/null || true
            rmdir "$GADGET/strings/0x409" 2>/dev/null || true
            rmdir "$GADGET" 2>/dev/null || true
        fi
    "#;

    executar_comando_root(cmd)
}

// ==========================================
// Interface Gráfica com eframe / egui
// ==========================================

struct MeuApp {
    status_msg: String,
    is_busy: bool,
    imagens_montadas: Vec<PathBuf>,
    tamanho_selecionado: String,
    tamanhos_disponiveis: Vec<&'static str>,
    tx: Sender<AppMessage>,
    rx: Receiver<AppMessage>,
}

impl MeuApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let (tx, rx) = unbounded();
        let app = Self {
            status_msg: "Verificando dispositivos...".to_string(),
            is_busy: true,
            imagens_montadas: Vec::new(),
            tamanho_selecionado: "1G".to_string(),
            tamanhos_disponiveis: vec!["512M", "1G", "2G", "4G", "8G", "16G", "32G", "64G"],
            tx,
            rx,
        };

        // Verifica o estado inicial ao iniciar o app
        let tx_init = app.tx.clone();
        let ctx = cc.egui_ctx.clone();
        thread::spawn(move || {
            let detectadas = detectar_imagens_montadas();
            let total = detectadas.len();
            tx_init.send(AppMessage::ListUpdated(detectadas)).ok();
            if total > 0 {
                tx_init
                    .send(AppMessage::Status(format!("{total} unidade(s) ativa(s) detectada(s).")))
                    .ok();
            } else {
                tx_init.send(AppMessage::Status("Pronto".to_string())).ok();
            }
            ctx.request_repaint();
        });

        app
    }

    fn criar_nova_imagem(&self, ctx: egui::Context) {
        let tx = self.tx.clone();
        let tamanho = self.tamanho_selecionado.clone();

        thread::spawn(move || {
            let nome_sugerido = format!("pendrive-{tamanho}.img");
            let dialog = rfd::FileDialog::new()
                .set_file_name(&nome_sugerido)
                .add_filter("Imagem de Disco", &["img"]);

            if let Some(caminho) = dialog.save_file() {
                tx.send(AppMessage::Status(format!("Criando imagem ({tamanho})..."))).ok();
                ctx.request_repaint();

                match criar_imagem_ext4(&caminho, &tamanho) {
                    Ok(_) => {
                        let nome = caminho.file_name().unwrap_or_default().to_string_lossy().to_string();
                        tx.send(AppMessage::Status(format!("Imagem '{nome}' criada com sucesso!"))).ok();
                    }
                    Err(e) => {
                        tx.send(AppMessage::Error(e)).ok();
                    }
                }
            } else {
                tx.send(AppMessage::Canceled).ok();
            }
            ctx.request_repaint();
        });
    }

    fn adicionar_imagem(&self, ctx: egui::Context) {
        let tx = self.tx.clone();
        let mut nova_lista = self.imagens_montadas.clone();

        thread::spawn(move || {
            let dialog = rfd::FileDialog::new()
                .add_filter("Imagens de Disco", &["img", "iso", "bin"]);

            if let Some(path) = dialog.pick_file() {
                let nome = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                tx.send(AppMessage::Status(format!("Adicionando {nome}..."))).ok();
                ctx.request_repaint();

                nova_lista.push(path);

                match sincronizar_gadget(&nova_lista) {
                    Ok(_) => {
                        tx.send(AppMessage::ListUpdated(nova_lista)).ok();
                        tx.send(AppMessage::Status(format!("Montado: {nome}"))).ok();
                    }
                    Err(e) => {
                        tx.send(AppMessage::Error(e)).ok();
                    }
                }
            } else {
                tx.send(AppMessage::Canceled).ok();
            }
            ctx.request_repaint();
        });
    }

    fn remover_imagem(&self, ctx: egui::Context, index: usize) {
        let tx = self.tx.clone();
        let mut nova_lista = self.imagens_montadas.clone();

        thread::spawn(move || {
            if index < nova_lista.len() {
                let removido = nova_lista.remove(index);
                let nome = removido.file_name().unwrap_or_default().to_string_lossy().to_string();

                tx.send(AppMessage::Status(format!("Removendo {nome}..."))).ok();
                ctx.request_repaint();

                match sincronizar_gadget(&nova_lista) {
                    Ok(_) => {
                        tx.send(AppMessage::ListUpdated(nova_lista)).ok();
                        tx.send(AppMessage::Status(format!("Desmontado: {nome}"))).ok();
                    }
                    Err(e) => {
                        tx.send(AppMessage::Error(e)).ok();
                    }
                }
            }
            ctx.request_repaint();
        });
    }

    fn desmontar_todas(&self, ctx: egui::Context) {
        let tx = self.tx.clone();
        thread::spawn(move || {
            tx.send(AppMessage::Status("Desmontando tudo...".into())).ok();
            ctx.request_repaint();

            match desmontar_tudo() {
                Ok(_) => {
                    tx.send(AppMessage::ListUpdated(Vec::new())).ok();
                    tx.send(AppMessage::Status("Todas as imagens foram desconectadas!".into())).ok();
                }
                Err(e) => {
                    tx.send(AppMessage::Error(e)).ok();
                }
            }
            ctx.request_repaint();
        });
    }
}

impl eframe::App for MeuApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                AppMessage::Status(s) => {
                    self.status_msg = s;
                    self.is_busy = false;
                }
                AppMessage::Error(e) => {
                    self.status_msg = format!("Erro: {e}");
                    self.is_busy = false;
                }
                AppMessage::ListUpdated(nova_lista) => {
                    self.imagens_montadas = nova_lista;
                    self.is_busy = false;
                }
                AppMessage::Canceled => {
                    self.is_busy = false;
                }
            }
        }

        ui.vertical_centered(|ui| {
            // Seção de Criação de Imagens
            ui.group(|ui| {
                ui.label(egui::RichText::new("Criar novo Pendrive").strong());
                ui.add_space(4.0);

                ui.add_enabled_ui(!self.is_busy, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label("Tamanho:");
                        egui::ComboBox::from_id_salt("combo_tamanho")
                            .selected_text(&self.tamanho_selecionado)
                            .show_ui(ui, |ui| {
                                for tam in &self.tamanhos_disponiveis {
                                    ui.selectable_value(&mut self.tamanho_selecionado, tam.to_string(), *tam);
                                }
                            });

                        if ui.button("💾 Criar").clicked() {
                            self.is_busy = true;
                            self.criar_nova_imagem(ui.ctx().clone());
                        }
                    });
                });
            });

            ui.add_space(8.0);

            // Seção de Ações das Imagens
            ui.horizontal(|ui| {
                ui.add_space(10.0);

                ui.add_enabled_ui(!self.is_busy, |ui| {
                    if ui.button("➕ Adicionar Imagem").clicked() {
                        self.is_busy = true;
                        self.adicionar_imagem(ui.ctx().clone());
                    }
                });

                // Botão "Desmontar Tudo" sempre visível
                let pode_desmontar = !self.is_busy && !self.imagens_montadas.is_empty();
                ui.add_enabled_ui(pode_desmontar, |ui| {
                    if ui.button("⏏ Desmontar Tudo").clicked() {
                        self.is_busy = true;
                        self.desmontar_todas(ui.ctx().clone());
                    }
                });
            });

            ui.add_space(8.0);
            ui.separator();

            ui.label(egui::RichText::new(format!("Unidades Ativas ({})", self.imagens_montadas.len())).strong());

            let mut remove_index = None;

            egui::ScrollArea::vertical().max_height(90.0).show(ui, |ui| {
                if self.imagens_montadas.is_empty() {
                    ui.label(egui::RichText::new("Nenhuma imagem montada").italics().color(egui::Color32::GRAY));
                } else {
                    for (i, img) in self.imagens_montadas.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add_space(10.0);

                            ui.add_enabled_ui(!self.is_busy, |ui| {
                                if ui.small_button("❌").on_hover_text("Desmontar esta unidade").clicked() {
                                    remove_index = Some(i);
                                }
                            });

                            let nome_completo = img.file_name().unwrap_or_default().to_string_lossy();
                            let nome_curto = truncar_nome(&nome_completo, 25);
                            ui.label(format!("DRIVE {i}: {nome_curto}"))
                                .on_hover_text(img.to_string_lossy());
                        });
                    }
                }
            });

            if let Some(i) = remove_index {
                self.is_busy = true;
                self.remover_imagem(ui.ctx().clone(), i);
            }

            ui.separator();
            ui.add_space(4.0);

            let cor_texto = if self.status_msg.starts_with("Erro") {
                egui::Color32::LIGHT_RED
            } else {
                egui::Color32::GRAY
            };

            ui.label(egui::RichText::new(&self.status_msg).small().color(cor_texto));

            ui.add_space(5.0);

            if self.is_busy {
                ui.add_space(4.0);
                ui.spinner();
                ui.ctx().request_repaint();
            }
        });

        let content_size = ui.min_size();
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(content_size));
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([280.0, 250.0])
            .with_max_inner_size([280.0, 250.0])
            .with_resizable(false),
        ..Default::default()
        
    };

    eframe::run_native(
        "Pendrive Virtual",
        options,
        Box::new(|cc| Ok(Box::new(MeuApp::new(cc)))),
    )
}