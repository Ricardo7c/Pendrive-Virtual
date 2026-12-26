use iced::border::Radius;
use iced::futures::SinkExt;
use iced::widget::{
    button, checkbox, column, container, horizontal_space, opaque, pick_list, progress_bar, row,
    scrollable, stack, text, text_input,
};
use iced::{Alignment, Border, Color, Element, Length, Size, Subscription, Task, Theme};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
};

const MAX_SLOTS: usize = 8;

// ==========================================
// Sessão Root Persistente (Worker em Background)
// ==========================================

#[derive(Clone)]
struct RootSession {
    child: Arc<Mutex<Child>>,
}

impl RootSession {
    fn new() -> Result<Self, String> {
        let mut child = Command::new("pkexec")
            .args(["sh"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Falha ao invocar pkexec: {e}"))?;

        if let Some(stdin) = child.stdin.as_mut() {
            writeln!(stdin, "echo READY").map_err(|e| e.to_string())?;
            stdin.flush().map_err(|e| e.to_string())?;
        }

        if let Some(stdout) = child.stdout.as_mut() {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            reader.read_line(&mut line).map_err(|e| e.to_string())?;
            if line.trim() != "READY" {
                return Err("Autenticacao root cancelada ou recusada".into());
            }
        }

        Ok(Self {
            child: Arc::new(Mutex::new(child)),
        })
    }

    fn executar(&self, script: &str) -> Result<(), String> {
        let mut child = self.child.lock().unwrap();
        let token = "__CMD_DONE__";
        let script_encapsulado = format!("{script}\nRET=$?\necho \"{token}:$RET\"\n");

        if let Some(stdin) = child.stdin.as_mut() {
            stdin
                .write_all(script_encapsulado.as_bytes())
                .map_err(|e| format!("Falha ao enviar comando ao worker: {e}"))?;
            stdin
                .flush()
                .map_err(|e| format!("Falha ao descarregar buffer: {e}"))?;
        }

        if let Some(stdout) = child.stdout.as_mut() {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();

            loop {
                line.clear();
                let bytes = reader
                    .read_line(&mut line)
                    .map_err(|e| format!("Falha ao ler retorno: {e}"))?;
                if bytes == 0 {
                    return Err("Sessao root foi encerrada inesperadamente".into());
                }

                let trimmed = line.trim();
                if let Some(code_str) = trimmed.strip_prefix(&format!("{token}:")) {
                    let code: i32 = code_str.parse().unwrap_or(-1);
                    if code == 0 {
                        return Ok(());
                    } else {
                        return Err(format!("Operacao falhou com codigo de saida: {code}"));
                    }
                }
            }
        }

        Err("Falha de comunicacao com processo root".into())
    }
}

// ==========================================
// Estruturas de Configuração e Dados
// ==========================================

#[derive(Debug, Clone, PartialEq)]
enum SistemaArquivos {
    Ext4,
    Fat32,
    ExFat,
}

impl SistemaArquivos {
    const TODOS: &'static [Self] = &[Self::Ext4, Self::Fat32, Self::ExFat];

    fn as_str(&self) -> &'static str {
        match self {
            Self::Ext4 => "EXT4",
            Self::Fat32 => "FAT32",
            Self::ExFat => "exFAT",
        }
    }
}

impl std::fmt::Display for SistemaArquivos {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ConfigUsb {
    vendor_id: String,
    product_id: String,
    serial: String,
    manufacturer: String,
    product: String,
}

impl Default for ConfigUsb {
    fn default() -> Self {
        Self {
            vendor_id: "0x1d6b".to_string(),
            product_id: "0x0104".to_string(),
            serial: "1234567890".to_string(),
            manufacturer: "Virtual USB".to_string(),
            product: "Virtual Multi-Drive".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ImagemMontada {
    caminho: PathBuf,
    read_only: bool,
    cdrom: bool,
    slot: usize,
}

#[derive(Debug, Clone, PartialEq)]
struct ImagemInfo {
    caminho: PathBuf,
    nome: String,
    tamanho_real: String,
    tamanho_virtual: String,
    read_only: bool,
    cdrom: bool,
}

// ==========================================
// Operações de Sistema
// ==========================================

fn formatar_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn extrair_detalhes_imagem(caminho: &Path) -> (String, String) {
    if let Ok(meta) = fs::metadata(caminho) {
        let tam_virtual_bytes = meta.len();
        let tam_real_bytes = meta.blocks() * 512;

        (
            formatar_bytes(tam_real_bytes),
            formatar_bytes(tam_virtual_bytes),
        )
    } else {
        ("-".to_string(), "-".to_string())
    }
}

fn criar_imagem(
    session: &RootSession,
    caminho: &PathBuf,
    tamanho: &str,
    fs_type: &SistemaArquivos,
) -> Result<(), String> {
    let caminho_str = caminho.to_string_lossy();

    let parent = caminho.parent().unwrap_or_else(|| Path::new("."));
    let meta = fs::metadata(parent).map_err(|e| format!("Erro ao ler permissoes: {e}"))?;
    let uid = meta.uid();
    let gid = meta.gid();

    let format_cmd = match fs_type {
        SistemaArquivos::Ext4 => format!(
            r#"
            mkfs.ext4 -F "{caminho_str}" || exit 1
            TMP_MNT=$(mktemp -d)
            mount -o loop "{caminho_str}" "$TMP_MNT" || exit 1
            chmod 777 "$TMP_MNT"
            chown {uid}:{gid} "$TMP_MNT"
            umount "$TMP_MNT"
            rmdir "$TMP_MNT"
            "#
        ),
        SistemaArquivos::Fat32 => format!("mkfs.vfat -F 32 \"{caminho_str}\" || exit 1"),
        SistemaArquivos::ExFat => format!("mkfs.exfat \"{caminho_str}\" || exit 1"),
    };

    let cmd = format!(
        r#"
        fallocate -l "{tamanho}" "{caminho_str}" || exit 1
        {format_cmd}
        chown {uid}:{gid} "{caminho_str}"
        "#
    );

    session.executar(&cmd)
}

fn detectar_imagens_montadas() -> Vec<ImagemMontada> {
    let mut imagens = Vec::new();
    let gadget_base = Path::new("/sys/kernel/config/usb_gadget");

    if let Ok(entries) = fs::read_dir(gadget_base) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(slot_str) = name.strip_prefix("pendrive_") {
                if let Ok(slot) = slot_str.parse::<usize>() {
                    let lun_path = entry.path().join("functions/mass_storage.usb0/lun.0");
                    let file_path = lun_path.join("file");
                    let ro_path = lun_path.join("ro");
                    let cdrom_path = lun_path.join("cdrom");

                    if let Ok(content) = fs::read_to_string(file_path) {
                        let img_path_str = content.trim();
                        if !img_path_str.is_empty() {
                            let path = PathBuf::from(img_path_str);
                            if path.exists() {
                                let ro = fs::read_to_string(ro_path)
                                    .map(|v| v.trim() == "1")
                                    .unwrap_or(false);
                                let cdrom = fs::read_to_string(cdrom_path)
                                    .map(|v| v.trim() == "1")
                                    .unwrap_or(false);

                                let canonical = path.canonicalize().unwrap_or(path);
                                imagens.push(ImagemMontada {
                                    caminho: canonical,
                                    read_only: ro,
                                    cdrom,
                                    slot,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    imagens.sort_by_key(|i| i.slot);
    imagens
}

fn listar_imagens_locais() -> Vec<ImagemInfo> {
    let mut encontradas = Vec::new();
    let base_dir = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));

    if let Ok(entries) = fs::read_dir(base_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                    let ext_lower = ext.to_lowercase();
                    if matches!(ext_lower.as_str(), "img" | "iso" | "bin") {
                        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
                        let nome = path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string();

                        let (tam_real, tam_virtual) = extrair_detalhes_imagem(&canonical);

                        encontradas.push(ImagemInfo {
                            caminho: canonical,
                            nome,
                            tamanho_real: tam_real,
                            tamanho_virtual: tam_virtual,
                            read_only: false,
                            cdrom: false,
                        });
                    }
                }
            }
        }
    }

    encontradas.sort_by(|a, b| a.nome.cmp(&b.nome));
    encontradas
}

fn truncar_nome(nome: &str, max_len: usize) -> String {
    let mut chars = nome.chars();
    let truncated: String = chars.by_ref().take(max_len).collect();
    if chars.next().is_some() {
        format!("{truncated}...")
    } else {
        truncated
    }
}

fn garantir_dummy_hcd(session: &RootSession) -> Result<(), String> {
    let cmd = format!(
        r#"
        if [ ! -e "/sys/class/udc/dummy_udc.{}" ]; then
            modprobe -r dummy_hcd 2>/dev/null || true
            modprobe dummy_hcd num={MAX_SLOTS} || exit 1
        fi
        modprobe libcomposite || exit 1
        if ! mountpoint -q /sys/kernel/config; then
            mount -t configfs none /sys/kernel/config
        fi
        "#,
        MAX_SLOTS - 1
    );
    session.executar(&cmd)
}

fn montar_dispositivo_individual(
    session: &RootSession,
    img: &ImagemMontada,
    config: &ConfigUsb,
) -> Result<(), String> {
    garantir_dummy_hcd(session)?;

    let canonical = img
        .caminho
        .canonicalize()
        .map_err(|e| format!("Erro no arquivo '{}': {e}", img.caminho.display()))?;
    let path = canonical.to_string_lossy();
    let ro = if img.read_only { "1" } else { "0" };
    let cd = if img.cdrom { "1" } else { "0" };
    let slot = img.slot;

    let serial_unico = format!("{}-{}", config.serial, slot);
    let nome_prod = canonical
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();

    let cmd = format!(
        r#"
        GADGET="/sys/kernel/config/usb_gadget/pendrive_{slot}"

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

        mkdir -p "$GADGET/strings/0x409"
        echo {vid} > "$GADGET/idVendor"
        echo {pid} > "$GADGET/idProduct"
        echo "{serial_unico}" > "$GADGET/strings/0x409/serialnumber"
        echo "{mfg}" > "$GADGET/strings/0x409/manufacturer"
        echo "{prod} ({nome_prod})" > "$GADGET/strings/0x409/product"

        mkdir -p "$GADGET/functions/mass_storage.usb0/lun.0"
        echo {ro} > "$GADGET/functions/mass_storage.usb0/lun.0/ro"
        echo {cd} > "$GADGET/functions/mass_storage.usb0/lun.0/cdrom"
        echo 1 > "$GADGET/functions/mass_storage.usb0/lun.0/removable"
        echo "{path}" > "$GADGET/functions/mass_storage.usb0/lun.0/file"

        mkdir -p "$GADGET/configs/c.1/strings/0x409"
        echo "Mass Storage Configuration" > "$GADGET/configs/c.1/strings/0x409/configuration"
        ln -s "$GADGET/functions/mass_storage.usb0" "$GADGET/configs/c.1/mass_storage.usb0"

        echo "dummy_udc.{slot}" > "$GADGET/UDC"
        "#,
        vid = config.vendor_id,
        pid = config.product_id,
        mfg = config.manufacturer,
        prod = config.product,
    );

    session.executar(&cmd)
}

fn desmontar_dispositivo_individual(session: &RootSession, slot: usize) -> Result<(), String> {
    let cmd = format!(
        r#"
        GADGET="/sys/kernel/config/usb_gadget/pendrive_{slot}"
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
        "#
    );
    session.executar(&cmd)
}

fn desmontar_tudo(session: &RootSession) -> Result<(), String> {
    let cmd = r#"
        for GADGET in /sys/kernel/config/usb_gadget/pendrive_*; do
            [ -d "$GADGET" ] || continue
            [ -e "$GADGET/UDC" ] && echo "" > "$GADGET/UDC"
            [ -L "$GADGET/configs/c.1/mass_storage.usb0" ] && rm -f "$GADGET/configs/c.1/mass_storage.usb0"
            rmdir "$GADGET/functions/mass_storage.usb0/lun."* 2>/dev/null || true
            rmdir "$GADGET/functions/mass_storage.usb0" 2>/dev/null || true
            rmdir "$GADGET/configs/c.1/strings/0x409" 2>/dev/null || true
            rmdir "$GADGET/configs/c.1" 2>/dev/null || true
            rmdir "$GADGET/strings/0x409" 2>/dev/null || true
            rmdir "$GADGET" 2>/dev/null || true
        done
    "#;

    session.executar(cmd)
}

fn estilo_card_montado(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Color::from_rgba(0.12, 0.35, 0.18, 0.45).into()),
        border: Border {
            color: Color::from_rgb(0.25, 0.65, 0.35),
            width: 1.0,
            radius: Radius::from(6.0),
        },
        ..container::Style::default()
    }
}

// ==========================================
// Interface Gráfica com Iced
// ==========================================

#[derive(Debug, Clone)]
enum Message {
    TamanhoMudou(String),
    FsMudou(SistemaArquivos),
    AlternarPainelConfig,
    VidMudou(String),
    PidMudou(String),
    SerialMudou(String),
    MfgMudou(String),
    ProdMudou(String),
    ToggleRo(usize, bool),
    ToggleCdrom(usize, bool),
    SolicitarCriarImagem,
    SolicitarAtualizarLista,
    SolicitarAlternarMontagem(usize),
    SolicitarOtimizar(PathBuf),
    ProgressoOtimizacao(f32),
    SolicitarConfirmarExclusao(PathBuf),
    ExecutarExclusao,
    CancelarExclusao,
    SolicitarDesmontarTudo,
    OperacaoConcluida(Result<(String, Vec<ImagemInfo>, Vec<ImagemMontada>), String>),
    Cancelado,
    DiretorioModificado,
}

struct MeuApp {
    session: RootSession,
    status_msg: String,
    is_busy: bool,
    progresso_otimizacao: Option<f32>,
    caminho_otimizacao_ativa: Option<PathBuf>,
    imagens_locais: Vec<ImagemInfo>,
    imagens_montadas: Vec<ImagemMontada>,
    tamanho_selecionado: String,
    tamanhos_disponiveis: Vec<String>,
    fs_selecionado: SistemaArquivos,
    config_usb: ConfigUsb,
    mostrar_config: bool,
    caminho_exclusao_pendente: Option<PathBuf>,
}

impl MeuApp {
    fn new(session: RootSession) -> (Self, Task<Message>) {
        let app = Self {
            session,
            status_msg: "Inicializado com sucesso.".to_string(),
            is_busy: true,
            progresso_otimizacao: None,
            caminho_otimizacao_ativa: None,
            imagens_locais: Vec::new(),
            imagens_montadas: Vec::new(),
            tamanho_selecionado: "1G".to_string(),
            tamanhos_disponiveis: vec![
                "512M".into(),
                "1G".into(),
                "2G".into(),
                "4G".into(),
                "8G".into(),
                "16G".into(),
                "32G".into(),
                "64G".into(),
            ],
            fs_selecionado: SistemaArquivos::Ext4,
            config_usb: ConfigUsb::default(),
            mostrar_config: false,
            caminho_exclusao_pendente: None,
        };

        let task = Task::perform(
            async {
                let locais = listar_imagens_locais();
                let montadas = detectar_imagens_montadas();
                let msg = format!(
                    "{} imagem(ns) encontrada(s), {} montada(s)",
                    locais.len(),
                    montadas.len()
                );
                Ok((msg, locais, montadas))
            },
            Message::OperacaoConcluida,
        );

        (app, task)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::TamanhoMudou(novo_tam) => {
                self.tamanho_selecionado = novo_tam;
                Task::none()
            }
            Message::FsMudou(novo_fs) => {
                self.fs_selecionado = novo_fs;
                Task::none()
            }
            Message::AlternarPainelConfig => {
                self.mostrar_config = !self.mostrar_config;
                Task::none()
            }
            Message::VidMudou(val) => {
                self.config_usb.vendor_id = val;
                Task::none()
            }
            Message::PidMudou(val) => {
                self.config_usb.product_id = val;
                Task::none()
            }
            Message::SerialMudou(val) => {
                self.config_usb.serial = val;
                Task::none()
            }
            Message::MfgMudou(val) => {
                self.config_usb.manufacturer = val;
                Task::none()
            }
            Message::ProdMudou(val) => {
                self.config_usb.product = val;
                Task::none()
            }
            Message::ToggleRo(idx, val) => {
                if let Some(img) = self.imagens_locais.get_mut(idx) {
                    img.read_only = val;
                }
                Task::none()
            }
            Message::ToggleCdrom(idx, val) => {
                if let Some(img) = self.imagens_locais.get_mut(idx) {
                    img.cdrom = val;
                    if val {
                        img.read_only = true;
                    }
                }
                Task::none()
            }

            Message::SolicitarCriarImagem => {
                self.is_busy = true;
                let tamanho = self.tamanho_selecionado.clone();
                let fs_type = self.fs_selecionado.clone();
                let montadas = self.imagens_montadas.clone();
                let session = self.session.clone();

                Task::perform(
                    async move {
                        let base_dir = env::current_exe()
                            .ok()
                            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
                            .unwrap_or_else(|| PathBuf::from("."));

                        let nome_sugerido = format!("pendrive-{tamanho}.img");
                        let file_opt = rfd::AsyncFileDialog::new()
                            .set_directory(&base_dir)
                            .set_file_name(&nome_sugerido)
                            .add_filter("Imagem de Disco", &["img"])
                            .save_file()
                            .await;

                        if let Some(file) = file_opt {
                            let caminho = file.path().to_path_buf();
                            match criar_imagem(&session, &caminho, &tamanho, &fs_type) {
                                Ok(_) => {
                                    let locais = listar_imagens_locais();
                                    let nome = caminho
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .to_string();
                                    Ok((
                                        format!("Imagem '{nome}' criada ({})!", fs_type.as_str()),
                                        locais,
                                        montadas,
                                    ))
                                }
                                Err(e) => Err(e),
                            }
                        } else {
                            Err("__CANCELED__".to_string())
                        }
                    },
                    |res| match res {
                        Ok(val) => Message::OperacaoConcluida(Ok(val)),
                        Err(e) if e == "__CANCELED__" => Message::Cancelado,
                        Err(e) => Message::OperacaoConcluida(Err(e)),
                    },
                )
            }

            Message::SolicitarAtualizarLista | Message::DiretorioModificado => {
                if self.is_busy {
                    return Task::none();
                }
                self.is_busy = true;
                Task::perform(
                    async {
                        let locais = listar_imagens_locais();
                        let montadas = detectar_imagens_montadas();
                        Ok((
                            format!(
                                "Lista atualizada: {} no total, {} ativa(s)",
                                locais.len(),
                                montadas.len()
                            ),
                            locais,
                            montadas,
                        ))
                    },
                    Message::OperacaoConcluida,
                )
            }

            Message::SolicitarAlternarMontagem(idx) => {
                self.is_busy = true;
                let info = match self.imagens_locais.get(idx) {
                    Some(i) => i.clone(),
                    None => {
                        self.is_busy = false;
                        return Task::none();
                    }
                };

                let mut nova_montadas = self.imagens_montadas.clone();
                let config = self.config_usb.clone();
                let session = self.session.clone();

                Task::perform(
                    async move {
                        let canonical = info.caminho.canonicalize().unwrap_or(info.caminho.clone());
                        let nome = info.nome.clone();

                        if let Some(pos) = nova_montadas
                            .iter()
                            .position(|m| m.caminho == canonical)
                        {
                            let slot = nova_montadas[pos].slot;
                            desmontar_dispositivo_individual(&session, slot)?;
                            nova_montadas.remove(pos);
                            let locais = listar_imagens_locais();
                            Ok((format!("Desmontado: {nome}"), locais, nova_montadas))
                        } else {
                            let slot_livre = (0..MAX_SLOTS)
                                .find(|s| !nova_montadas.iter().any(|m| m.slot == *s))
                                .ok_or_else(|| {
                                    format!(
                                        "Limite de {MAX_SLOTS} dispositivos simultaneos atingido."
                                    )
                                })?;

                            let novo = ImagemMontada {
                                caminho: canonical,
                                read_only: info.read_only,
                                cdrom: info.cdrom,
                                slot: slot_livre,
                            };

                            montar_dispositivo_individual(&session, &novo, &config)?;
                            nova_montadas.push(novo);
                            nova_montadas.sort_by_key(|m| m.slot);
                            let locais = listar_imagens_locais();
                            Ok((
                                format!("Montado: {nome} (porta {slot_livre})"),
                                locais,
                                nova_montadas,
                            ))
                        }
                    },
                    Message::OperacaoConcluida,
                )
            }

            Message::SolicitarOtimizar(caminho) => {
                self.is_busy = true;
                self.progresso_otimizacao = Some(0.0);
                self.caminho_otimizacao_ativa = Some(caminho);
                self.status_msg = "Otimizando espaco...".to_string();
                Task::none()
            }

            Message::ProgressoOtimizacao(pct) => {
                self.progresso_otimizacao = Some(pct);
                Task::none()
            }

            Message::SolicitarConfirmarExclusao(caminho) => {
                self.caminho_exclusao_pendente = Some(caminho);
                Task::none()
            }
            Message::CancelarExclusao => {
                self.caminho_exclusao_pendente = None;
                Task::none()
            }
            Message::ExecutarExclusao => {
                if let Some(caminho) = self.caminho_exclusao_pendente.take() {
                    self.is_busy = true;
                    let montadas = self.imagens_montadas.clone();
                    Task::perform(
                        async move {
                            fs::remove_file(&caminho)
                                .map_err(|e| format!("Falha ao excluir arquivo: {e}"))?;
                            let locais = listar_imagens_locais();
                            Ok(("Arquivo excluido com sucesso!".to_string(), locais, montadas))
                        },
                        Message::OperacaoConcluida,
                    )
                } else {
                    Task::none()
                }
            }

            Message::SolicitarDesmontarTudo => {
                self.is_busy = true;
                let session = self.session.clone();

                Task::perform(
                    async move {
                        match desmontar_tudo(&session) {
                            Ok(_) => {
                                let locais = listar_imagens_locais();
                                Ok((
                                    "Todas as imagens foram desconectadas!".into(),
                                    locais,
                                    Vec::new(),
                                ))
                            }
                            Err(e) => Err(e),
                        }
                    },
                    Message::OperacaoConcluida,
                )
            }

            Message::OperacaoConcluida(res) => {
                self.is_busy = false;
                self.progresso_otimizacao = None;
                self.caminho_otimizacao_ativa = None;

                match res {
                    Ok((msg, mut locais, montadas)) => {
                        self.status_msg = msg;
                        for local in &mut locais {
                            if let Some(antigo) = self
                                .imagens_locais
                                .iter()
                                .find(|l| l.caminho == local.caminho)
                            {
                                local.read_only = antigo.read_only;
                                local.cdrom = antigo.cdrom;
                            }
                        }
                        self.imagens_locais = locais;
                        self.imagens_montadas = montadas;
                    }
                    Err(e) => {
                        self.status_msg = format!("Erro: {e}");
                    }
                }
                Task::none()
            }

            Message::Cancelado => {
                self.is_busy = false;
                self.progresso_otimizacao = None;
                self.caminho_otimizacao_ativa = None;
                Task::none()
            }
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let watcher_sub = Subscription::run(|| {
            iced::stream::channel(10, |mut output| async move {
                let (tx, rx) = mpsc::channel();
                let mut watcher = match RecommendedWatcher::new(
                    move |res: Result<Event, notify::Error>| {
                        if let Ok(event) = res {
                            if event.kind.is_create()
                                || event.kind.is_remove()
                                || event.kind.is_modify()
                            {
                                let _ = tx.send(());
                            }
                        }
                    },
                    notify::Config::default(),
                ) {
                    Ok(w) => w,
                    Err(_) => return,
                };

                let base_dir = env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|p| p.to_path_buf()))
                    .unwrap_or_else(|| PathBuf::from("."));

                if watcher.watch(&base_dir, RecursiveMode::NonRecursive).is_err() {
                    return;
                }

                loop {
                    if rx.recv().is_ok() {
                        let _ = output.try_send(Message::DiretorioModificado);
                    }
                }
            })
        });

        let otimizacao_sub = if let Some(caminho) = &self.caminho_otimizacao_ativa {
            let caminho_clone = caminho.clone();
            let session = self.session.clone();

            Subscription::run_with_id(
                format!("otimizar-{}", caminho.to_string_lossy()),
                iced::stream::channel(50, move |mut output| async move {
                    let caminho_str = caminho_clone.to_string_lossy();
                    let script = format!(
                        r#"
                        TMP_MNT=$(mktemp -d)
                        mount -o loop "{caminho_str}" "$TMP_MNT" || exit 1
                        
                        if ! fstrim -v "$TMP_MNT" 2>/dev/null; then
                            dd if=/dev/zero of="$TMP_MNT/.zero.tmp" bs=4M status=progress 2>&1 || true
                            sync
                            rm -f "$TMP_MNT/.zero.tmp"
                        fi
                        
                        sync
                        umount "$TMP_MNT"
                        rmdir "$TMP_MNT"
                        fallocate -d "{caminho_str}" || exit 1
                        "#
                    );

                    let res = session.executar(&script);
                    let _ = output.send(Message::ProgressoOtimizacao(100.0)).await;

                    match res {
                        Ok(_) => {
                            let locais = listar_imagens_locais();
                            let montadas = detectar_imagens_montadas();
                            let _ = output
                                .send(Message::OperacaoConcluida(Ok((
                                    "Imagem otimizada com sucesso!".to_string(),
                                    locais,
                                    montadas,
                                ))))
                                .await;
                        }
                        Err(e) => {
                            let _ = output.send(Message::OperacaoConcluida(Err(e))).await;
                        }
                    }
                }),
            )
        } else {
            Subscription::none()
        };

        Subscription::batch([watcher_sub, otimizacao_sub])
    }

    fn view(&self) -> Element<'_, Message> {
        // Seção: Criação de Imagem
        let combo_tamanho = pick_list(
            self.tamanhos_disponiveis.as_slice(),
            Some(&self.tamanho_selecionado),
            |val| Message::TamanhoMudou(val.clone()),
        );

        let combo_fs = pick_list(
            SistemaArquivos::TODOS,
            Some(&self.fs_selecionado),
            Message::FsMudou,
        );

        let btn_criar = button(text("Criar")).on_press_maybe(
            (!self.is_busy).then_some(Message::SolicitarCriarImagem),
        );

        let linha_criacao = row![
            text("Tamanho:").size(12),
            combo_tamanho,
            text("FS:").size(12),
            combo_fs,
            btn_criar
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let bloco_criacao = container(
            column![text("Criar novo Pendrive").size(13), linha_criacao]
                .spacing(4)
                .align_x(Alignment::Center),
        )
        .padding(4);

        // Seção: Configurações USB Retráteis
        let btn_toggle_config = button(
            text(if self.mostrar_config {
                "[-] Ocultar Configs USB"
            } else {
                "[+] Configs USB (VID/PID)"
            })
            .size(11),
        )
        .padding([2, 6])
        .on_press(Message::AlternarPainelConfig);

        let painel_config: Element<'_, Message> = if self.mostrar_config {
            let row1 = row![
                text("VID:").size(11),
                text_input("", &self.config_usb.vendor_id)
                    .on_input(Message::VidMudou)
                    .width(Length::Fixed(65.0)),
                text("PID:").size(11),
                text_input("", &self.config_usb.product_id)
                    .on_input(Message::PidMudou)
                    .width(Length::Fixed(65.0)),
                text("Serial:").size(11),
                text_input("", &self.config_usb.serial)
                    .on_input(Message::SerialMudou)
                    .width(Length::Fixed(90.0)),
            ]
            .spacing(4)
            .align_y(Alignment::Center);

            let row2 = row![
                text("Mfg:").size(11),
                text_input("", &self.config_usb.manufacturer)
                    .on_input(Message::MfgMudou)
                    .width(Length::Fixed(120.0)),
                text("Prod:").size(11),
                text_input("", &self.config_usb.product)
                    .on_input(Message::ProdMudou)
                    .width(Length::Fixed(120.0)),
            ]
            .spacing(4)
            .align_y(Alignment::Center);

            container(column![row1, row2].spacing(4))
                .padding(6)
                .style(container::bordered_box)
                .into()
        } else {
            column![].into()
        };

        // Seção: Ações Globais
        let btn_recarregar = button(text("Atualizar")).on_press_maybe(
            (!self.is_busy).then_some(Message::SolicitarAtualizarLista),
        );

        let pode_desmontar = !self.is_busy && !self.imagens_montadas.is_empty();
        let btn_desmontar_tudo = button(text("Desmontar Tudo"))
            .style(button::danger)
            .on_press_maybe(pode_desmontar.then_some(Message::SolicitarDesmontarTudo));

        let linha_acoes = row![
            btn_recarregar,
            btn_desmontar_tudo,
            horizontal_space(),
            btn_toggle_config
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        // Seção: Cards de Imagens
        let titulo_lista = text(format!(
            "Imagens Locais ({}/{})",
            self.imagens_montadas.len(),
            self.imagens_locais.len()
        ))
        .size(13);

        let lista_conteudo: Element<'_, Message> = if self.imagens_locais.is_empty() {
            container(text("Nenhum arquivo .img / .iso na pasta").size(12))
                .padding(12)
                .center_x(Length::Fill)
                .into()
        } else {
            let mut col_cards = column![].spacing(8);

            for (i, img) in self.imagens_locais.iter().enumerate() {
                let montada_opt = self
                    .imagens_montadas
                    .iter()
                    .find(|m| m.caminho == img.caminho);
                let esta_montada = montada_opt.is_some();

                let nome_curto = truncar_nome(&img.nome, 26);
                let tag_status = if let Some(m) = montada_opt {
                    format!("[MONTADO - USB {}]", m.slot)
                } else {
                    "[DISPONIVEL]".to_string()
                };

                let topo_card = row![
                    text(nome_curto).size(13),
                    horizontal_space(),
                    text(tag_status).size(11),
                ]
                .align_y(Alignment::Center);

                let chk_ro = checkbox("RO", img.read_only).size(12).on_toggle_maybe(
                    (!esta_montada && !self.is_busy)
                        .then_some(move |val| Message::ToggleRo(i, val)),
                );

                let chk_cd = checkbox("CD", img.cdrom).size(12).on_toggle_maybe(
                    (!esta_montada && !self.is_busy)
                        .then_some(move |val| Message::ToggleCdrom(i, val)),
                );

                let btn_otimizar = button(text("Otimizar").size(10))
                    .padding([2, 5])
                    .on_press_maybe(
                        (!esta_montada && !self.is_busy)
                            .then_some(Message::SolicitarOtimizar(img.caminho.clone())),
                    );

                let btn_excluir = button(text("Excluir").size(10))
                    .padding([2, 5])
                    .style(button::danger)
                    .on_press_maybe(
                        (!esta_montada && !self.is_busy)
                            .then_some(Message::SolicitarConfirmarExclusao(img.caminho.clone())),
                    );

                let btn_acao = if esta_montada {
                    button(text("Desmontar").size(11))
                        .padding([3, 10])
                        .style(button::danger)
                        .on_press_maybe(
                            (!self.is_busy).then_some(Message::SolicitarAlternarMontagem(i)),
                        )
                } else {
                    button(text("Montar").size(11))
                        .padding([3, 10])
                        .style(button::success)
                        .on_press_maybe(
                            (!self.is_busy).then_some(Message::SolicitarAlternarMontagem(i)),
                        )
                };

                let rodape_card = row![
                    text(format!("Uso: {} / {}", img.tamanho_real, img.tamanho_virtual)).size(10),
                    horizontal_space(),
                    chk_ro,
                    chk_cd,
                    btn_otimizar,
                    btn_excluir,
                    btn_acao,
                ]
                .spacing(6)
                .align_y(Alignment::Center);

                let estilo_card = if esta_montada {
                    estilo_card_montado
                } else {
                    container::bordered_box
                };

                let card = container(column![topo_card, rodape_card].spacing(6))
                    .padding(8)
                    .style(estilo_card);

                col_cards = col_cards.push(card);
            }

            scrollable(col_cards)
                .height(Length::Fixed(240.0))
                .into()
        };

        // Barra de Progresso Condicional
        let bloco_progresso: Element<'_, Message> = if let Some(pct) = self.progresso_otimizacao {
            column![
                row![
                    text("Otimizando espaco...").size(11),
                    horizontal_space(),
                    text(format!("{:.0}%", pct)).size(11),
                ],
                progress_bar(0.0..=100.0, pct).height(Length::Fixed(6.0)),
            ]
            .spacing(3)
            .into()
        } else {
            column![].into()
        };

        // Status & Indicador de Busy
        let status_label = if self.is_busy && self.progresso_otimizacao.is_none() {
            text(format!("Processando: {}", self.status_msg)).size(11)
        } else {
            text(&self.status_msg).size(11)
        };

        let conteudo_principal = column![
            bloco_criacao,
            painel_config,
            linha_acoes,
            titulo_lista,
            lista_conteudo,
            bloco_progresso,
            status_label
        ]
        .spacing(8)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        let view_base = container(conteudo_principal)
            .padding(10)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill);

        // Modal de Confirmação de Exclusão
        if let Some(caminho) = &self.caminho_exclusao_pendente {
            let nome = caminho.file_name().unwrap_or_default().to_string_lossy();
            let card_modal = container(
                column![
                    text("Confirmar Exclusao").size(14),
                    text(format!(
                        "Deseja apagar permanentemente o arquivo '{nome}'?"
                    ))
                    .size(11),
                    row![
                        button(text("Cancelar").size(11))
                            .padding([3, 8])
                            .on_press(Message::CancelarExclusao),
                        button(text("Confirmar").size(11))
                            .padding([3, 8])
                            .style(button::danger)
                            .on_press(Message::ExecutarExclusao),
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
            )
            .padding(12)
            .width(Length::Fixed(300.0))
            .style(container::bordered_box);

            let fundo_modal = container(opaque(card_modal))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill);

            stack![view_base, fundo_modal].into()
        } else {
            view_base.into()
        }
    }

    fn theme(&self) -> Theme {
        Theme::Dark
    }
}

fn main() -> iced::Result {
    let session = match RootSession::new() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Erro ao autenticar: {e}");
            std::process::exit(1);
        }
    };

    iced::application("Pendrive Virtual 3.0.0", MeuApp::update, MeuApp::view)
        .subscription(MeuApp::subscription)
        .theme(MeuApp::theme)
        .window_size(Size::new(480.0, 500.0))
        .resizable(false)
        .run_with(move || MeuApp::new(session))
}
