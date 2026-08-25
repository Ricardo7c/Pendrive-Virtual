
# Pendrive Virtual

O **Pendrive Virtual** é uma aplicação gráfica para Linux desenvolvida em **Rust** que permite emular unidades de armazenamento USB em massa (*USB Mass Storage*) utilizando o framework de **USB Gadget** do kernel Linux via `ConfigFS`. A ferramenta possibilita criar imagens de disco formatadas em EXT4, gerenciar múltiplos discos virtuais simultâneos (Multi-LUN) e detectar montagens ativas no sistema.

---

## 1. Visão Geral da Arquitetura

O sistema é dividido em três camadas fundamentais:

* **Interface Gráfica (GUI):** Construída com `eframe`/`egui`, operando em modo não bloqueante.
* **Comunicação Concorrente:** Mensageria assíncrona baseada em canais MPMC com o crate `crossbeam_channel`.
* **Mecanismo de Emulação e Privilégios:** Scripts inline executados via `pkexec` que interagem diretamente com o subsistema `/sys/kernel/config/usb_gadget/` do kernel Linux.

---

## 2. Dependências do Sistema e do Projeto

### Dependências do Linux

* **Polkit (`pkexec`):** Para elevação de privilégios gráficos.
* **Módulos do Kernel:** `dummy_hcd` e `libcomposite` (responsáveis pela emulação de controladora USB virtual).
* **Utilitários de Disco:** `fallocate`, `mkfs.ext4`.

### Dependências no `Cargo.toml`

```toml
[package]
name = "pendrive_virtual"
version = "0.1.0"
edition = "2021"

[dependencies]
eframe = "0.29"
rfd = "0.15"
crossbeam-channel = "0.5"

```

---

## 3. Funcionalidades Principais

### A. Criação de Novas Imagens EXT4

* Aloca espaço em disco de forma rápida utilizando o utilitário `fallocate`.
* Formata a imagem criada diretamente no formato `ext4` via `mkfs.ext4 -F`.
* Suporta seleção de tamanhos predefinidos: **512M, 1G, 2G, 4G, 8G, 16G, 32G e 64G**.
* Integração com seletor de arquivos gráfico (`rfd::FileDialog`).

### B. Emulação Multi-LUN (Várias Imagens Simultâneas)

* Permite adicionar arquivos de imagem (`.img`, `.iso`, `.bin`).


* Cada imagem é mapeada para uma Unidade Lógica (**LUN**) separada (`lun.0`, `lun.1`, etc.) sob uma única função de armazenamento em massa `mass_storage.usb0`.


* Todas as LUNs são exportadas sob o mesmo dispositivo USB virtual (`idVendor: 0x1d6b`, `idProduct: 0x0104`).



### C. Detecção Automática na Inicialização

* Ao abrir o aplicativo, o diretório `/sys/kernel/config/usb_gadget/pendrive/functions/mass_storage.usb0/` é inspecionado.
* O software lê os arquivos `file` de cada LUN ativa e carrega automaticamente as imagens montadas previamente para a interface gráfica.

### D. Interface e Controle de Ciclo de Vida

* **Desmontagem Individual:** Botão de remoção (❌) para cada LUN com sincronização dinâmica do gadget.
* **Desmontagem Total:** Botão **⏏ Desmontar Tudo** sempre visível, acionado de forma segura.
* **Feedback Visual:** Status de operação em tempo real com indicador de carregamento (spinner).
* **Truncamento Inteligente:** Nomes de arquivos longos são truncados com reticências para manter o alinhamento da interface, enquanto o caminho completo fica disponível via *tooltip* (ao passar o mouse).

---

## 4. Estrutura do Código-Fonte

### Funções do Núcleo do Sistema

| Função | Descrição |
| --- | --- |
| `executar_comando_root` | Encapsula chamadas de terminal via `pkexec sh -c` para ações que exigem `root`. |
| `criar_imagem_ext4` | Executa `fallocate` e `mkfs.ext4` para criar arquivos de imagem formatados. |
| `detectar_imagens_montadas` | Lê as entradas em `ConfigFS` para reconstruir a lista de unidades ativas no boot do app. |
| `sincronizar_gadget` | Reconstrói a árvore de diretórios do gadget USB com as LUNs especificadas e reinicializa o UDC. |
| `desmontar_tudo` | Desvincula o UDC e remove as definições do gadget em `/sys/kernel/config/usb_gadget/pendrive`. |
| `truncar_nome` | Utilitário para limitar o tamanho dos nomes exibidos na UI. |

### Fluxo de Mensagens Assíncronas (`AppMessage`)

* `Status(String)`: Atualiza a mensagem da barra inferior.
* `Error(String)`: Notifica erros críticos na interface em vermelho.
* `ListUpdated(Vec<PathBuf>)`: Atualiza o vetor de imagens montadas e libera o bloqueio de operações (`is_busy = false`).
* `Canceled`: Libera a UI caso um diálogo de arquivo seja cancelado pelo usuário.



---

## 5. Como Compilar e Executar

1. Certifique-se de que o Rust e o Cargo estão instalados:
```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

```


2. Compile e execute em modo release para melhor desempenho:
```bash
cargo run --release

```


3. Ao adicionar ou remover unidades, o sistema solicitará a senha de autenticação via **Polkit** para aplicar as modificações no subsistema USB do kernel.
