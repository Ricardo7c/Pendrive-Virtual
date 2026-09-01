use iced::widget::{button, column, container, horizontal_space, pick_list, row, scrollable, text};
use iced::{Alignment, Element, Length, Size, Task, Theme};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

// ==========================================
// Estruturas de Dados e Comandos
// ==========================================

#[derive(Debug, Clone, PartialEq)]
struct ImagemInfo {
    caminho: PathBuf,
    nome: String,
    tamanho_real: String,
    tamanho_virtual: String,
}

fn executar_comando_root(script_inline: &str) -> Result<(), String> {
    let output = Command::new("pkexec")
        .args(["sh", "-c", script_inline])
        .output()
        .map_err(|e| format!("Falha ao invocar pkexec: {e}"))?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        if msg.is_empty() {
            Err(format!(
                "Operacao cancelada ou falhou (codigo: {})",
                output.status
            ))
        } else {
            Err(format!("Erro ao executar: {msg}"))
        }
    }
}

fn extrair_detalhes_imagem(caminho: &Path) -> (String, String) {
    let output = Command::new("qemu-img")
        .arg("info")
        .arg(caminho)
        .output();

    let mut tam_real = "-".to_string();
    let mut tam_virtual = "-".to_string();

    if let Ok(out) = output {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            for linha in stdout.lines() {
                let linha = linha.trim();
                if linha.starts_with("virtual size:") {
                    let partes: Vec<&str> = linha.split(':').collect();
                    if partes.len() > 1 {
                        let valor = partes[1].trim();
                        tam_virtual = valor.split('(').next().unwrap_or(valor).trim().to_string();
                    }
                } else if linha.starts_with("disk size:") {
                    let partes: Vec<&str> = linha.split(':').collect();
                    if partes.len() > 1 {
                        tam_real = partes[1].trim().to_string();
                    }
                }
            }
        }
    }

    (tam_real, tam_virtual)
}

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

fn detectar_imagens_montadas() -> Vec<PathBuf> {
    let mut imagens = Vec::new();
    let funcs_path = Path::new("/sys/kernel/config/usb_gadget/pendrive/functions/mass_storage.usb0");

    if funcs_path.exists() {
        if let Ok(entries) = fs::read_dir(funcs_path) {
            let mut luns: Vec<_> = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().starts_with("lun."))
                .collect();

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
                            let canonical = path.canonicalize().unwrap_or(path);
                            imagens.push(canonical);
                        }
                    }
                }
            }
        }
    }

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

fn sincronizar_gadget(imagens: &[PathBuf]) -> Result<(), String> {
    if imagens.is_empty() {
        return desmontar_tudo();
    }

    let mut resolved_paths = Vec::new();
    for img in imagens {
        let canonical = img
            .canonicalize()
            .map_err(|e| format!("Erro no arquivo '{}': {e}", img.display()))?;
        resolved_paths.push(canonical.to_string_lossy().to_string());
    }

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
        echo 0x1d6b > "$GADGET/idVendor"
        echo 0x0104 > "$GADGET/idProduct"
        echo 1234567890 > "$GADGET/strings/0x409/serialnumber"
        echo "Virtual USB" > "$GADGET/strings/0x409/manufacturer"
        echo "Virtual Multi-Drive" > "$GADGET/strings/0x409/product"

        mkdir -p "$GADGET/functions/mass_storage.usb0"

        {luns_script}

        mkdir -p "$GADGET/configs/c.1/strings/0x409"
        echo "Mass Storage Configuration" > "$GADGET/configs/c.1/strings/0x409/configuration"
        ln -s "$GADGET/functions/mass_storage.usb0" "$GADGET/configs/c.1/mass_storage.usb0"

        echo dummy_udc.0 > "$GADGET/UDC"
        "#
    );

    executar_comando_root(&cmd)
}

// ==========================================
// Interface Grafica com Iced
// ==========================================

#[derive(Debug, Clone)]
enum Message {
    TamanhoMudou(String),
    SolicitarCriarImagem,
    SolicitarAtualizarLista,
    SolicitarAlternarMontagem(PathBuf),
    SolicitarDesmontarTudo,
    OperacaoConcluida(Result<(String, Vec<ImagemInfo>, Vec<PathBuf>), String>),
    Cancelado,
}

struct MeuApp {
    status_msg: String,
    is_busy: bool,
    imagens_locais: Vec<ImagemInfo>,
    imagens_montadas: Vec<PathBuf>,
    tamanho_selecionado: String,
    tamanhos_disponiveis: Vec<String>,
}

impl MeuApp {
    fn new() -> (Self, Task<Message>) {
        let app = Self {
            status_msg: "Escaneando diretorio...".to_string(),
            is_busy: true,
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

            Message::SolicitarCriarImagem => {
                self.is_busy = true;
                let tamanho = self.tamanho_selecionado.clone();
                let montadas = self.imagens_montadas.clone();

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
                            match criar_imagem_ext4(&caminho, &tamanho) {
                                Ok(_) => {
                                    let locais = listar_imagens_locais();
                                    let nome = caminho
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .to_string();
                                    Ok((
                                        format!("Imagem '{nome}' criada com sucesso!"),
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

            Message::SolicitarAtualizarLista => {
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

            Message::SolicitarAlternarMontagem(caminho) => {
                self.is_busy = true;
                let mut nova_montadas = self.imagens_montadas.clone();
                let canonical_caminho = caminho.canonicalize().unwrap_or(caminho.clone());

                Task::perform(
                    async move {
                        let nome = caminho
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string();

                        let msg_retorno = if let Some(pos) = nova_montadas
                            .iter()
                            .position(|p| p == &canonical_caminho)
                        {
                            nova_montadas.remove(pos);
                            format!("Desmontado: {nome}")
                        } else {
                            nova_montadas.push(canonical_caminho);
                            format!("Montado: {nome}")
                        };

                        match sincronizar_gadget(&nova_montadas) {
                            Ok(_) => {
                                let locais = listar_imagens_locais();
                                Ok((msg_retorno, locais, nova_montadas))
                            }
                            Err(e) => Err(e),
                        }
                    },
                    Message::OperacaoConcluida,
                )
            }

            Message::SolicitarDesmontarTudo => {
                self.is_busy = true;
                Task::perform(
                    async {
                        match desmontar_tudo() {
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
                match res {
                    Ok((msg, locais, montadas)) => {
                        self.status_msg = msg;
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
                Task::none()
            }
        }
    }

    fn view(&self) -> Element<'_, Message> {
        // Secao: Criar Novo Pendrive
        let combo_tamanho = pick_list(
            self.tamanhos_disponiveis.as_slice(),
            Some(&self.tamanho_selecionado),
            |val| Message::TamanhoMudou(val.clone()),
        );

        let btn_criar = button(text("Criar")).on_press_maybe(
            (!self.is_busy).then_some(Message::SolicitarCriarImagem),
        );

        let linha_criacao = row![text("Tamanho:"), combo_tamanho, btn_criar]
            .spacing(8)
            .align_y(Alignment::Center);

        let bloco_criacao = container(
            column![text("Criar novo Pendrive").size(14), linha_criacao]
                .spacing(6)
                .align_x(Alignment::Center),
        )
        .padding(6);

        // Secao: Acoes Globais (Recarregar / Desmontar Tudo)
        let btn_recarregar = button(text("Atualizar")).on_press_maybe(
            (!self.is_busy).then_some(Message::SolicitarAtualizarLista),
        );

        let pode_desmontar = !self.is_busy && !self.imagens_montadas.is_empty();
        let btn_desmontar_tudo = button(text("Desmontar Tudo"))
            .style(button::danger)
            .on_press_maybe(pode_desmontar.then_some(Message::SolicitarDesmontarTudo));

        let linha_acoes = row![btn_recarregar, btn_desmontar_tudo]
            .spacing(10)
            .align_y(Alignment::Center);

        // Secao: Lista de Imagens da Pasta
        let titulo_lista = text(format!(
            "Imagens Locais ({}/{})",
            self.imagens_montadas.len(),
            self.imagens_locais.len()
        ))
        .size(14);

        let lista_conteudo: Element<'_, Message> = if self.imagens_locais.is_empty() {
            text("Nenhum arquivo .img / .iso na pasta").size(13).into()
        } else {
            let mut col_itens = column![].spacing(6);

            for img in &self.imagens_locais {
                let esta_montada = self.imagens_montadas.contains(&img.caminho);

                let nome_curto = truncar_nome(&img.nome, 16);
                let descricao_tamanho = format!("({} / {})", img.tamanho_real, img.tamanho_virtual);

                let btn_acao = if esta_montada {
                    button(text("Desmontar").size(11))
                        .padding([3, 6])
                        .style(button::danger)
                        .on_press_maybe(
                            (!self.is_busy)
                                .then_some(Message::SolicitarAlternarMontagem(img.caminho.clone())),
                        )
                } else {
                    button(text("Montar").size(11))
                        .padding([3, 6])
                        .style(button::success)
                        .on_press_maybe(
                            (!self.is_busy)
                                .then_some(Message::SolicitarAlternarMontagem(img.caminho.clone())),
                        )
                };

                let info_texto = column![
                    text(nome_curto).size(13),
                    text(descricao_tamanho).size(10),
                ]
                .spacing(1);

                let item_row = row![
                    info_texto,
                    horizontal_space(),
                    btn_acao,
                ]
                .spacing(6)
                .align_y(Alignment::Center);

                col_itens = col_itens.push(item_row);
            }

            scrollable(col_itens)
                .height(Length::Fixed(150.0))
                .into()
        };

        // Status & Indicador de Busy
        let status_label = if self.is_busy {
            text(format!("Processando: {}", self.status_msg)).size(12)
        } else {
            text(&self.status_msg).size(12)
        };

        let conteudo_principal = column![
            bloco_criacao,
            linha_acoes,
            titulo_lista,
            lista_conteudo,
            status_label
        ]
        .spacing(8)
        .align_x(Alignment::Center)
        .width(Length::Fill);

        container(conteudo_principal)
            .padding(10)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .into()
    }

    fn theme(&self) -> Theme {
        Theme::Dark
    }
}

fn main() -> iced::Result {
    iced::application("Pendrive Virtual", MeuApp::update, MeuApp::view)
        .theme(MeuApp::theme)
        .window_size(Size::new(360.0, 370.0))
        .resizable(false)
        .run_with(MeuApp::new)
}