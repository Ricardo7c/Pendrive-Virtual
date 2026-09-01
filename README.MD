# 📖 Pendrive Virtual (v2.0)

## 1. Visão Geral

O **Pendrive Virtual** é uma aplicação para Linux desenvolvida em **Rust** com interface gráfica reativa em **Iced** que cria e emula unidades USB de armazenamento em massa (*Mass Storage Gadget*) diretamente em nível de kernel via **ConfigFS** e **dummy_hcd**.

O sistema permite:

* Criar imagens de disco formatadas em **EXT4** pré-alocadas de diferentes tamanhos (de 512 MB a 64 GB).
* Escanear e listar automaticamente imagens compatíveis (`.img`, `.iso`, `.bin`) presentes no diretório da aplicação.
* Inspecionar o tamanho real em disco e o tamanho virtual de cada imagem via `qemu-img`.
* Conectar múltiplas imagens simultaneamente como unidades independentes (**Multi-LUN / Multi-Drive**).
* Montar e desmontar individualmente ou em lote com sincronização dinâmica em tempo de execução.

---

## 2. Requisitos e Dependências do Sistema

### Módulos do Kernel Linux

* `dummy_hcd` (emulador de controladora USB Host/Device)
* `libcomposite` e `configfs` (configuração dinâmica de USB Gadgets)

### Utilitários do Sistema

* `pkexec` (Polkit) para elevação pontual de privilégios de administrador.
* `fallocate` (alocação rápida de espaço em disco).
* `mkfs.ext4` (formatação de sistema de arquivos EXT4).
* `qemu-img` (inspeção de metadados e tamanhos reais/virtuais das imagens).

---

## 3. Manual de Utilização da Interface

### 3.1. Criando um Novo Pendrive Virtual

1. No bloco superior **"Criar novo Pendrive"**, selecione o tamanho desejado no menu suspenso (*512M, 1G, 2G, 4G, 8G, 16G, 32G ou 64G*).
2. Clique no botão **`Criar`**.
3. Na janela de diálogo assíncrona, confirme o diretório e o nome do arquivo (`.img`).
4. Quando solicitado pelo sistema, insira sua senha de administrador (Polkit).
5. O arquivo será criado via `fallocate`, formatado em `EXT4` e adicionado à listagem automaticamente.

---

### 3.2. Listagem e Montagem de Imagens

1. Ao abrir o aplicativo, ele escaneia a pasta do executável em busca de imagens `.img`, `.iso` e `.bin`.
2. Para cada arquivo encontrado, a lista exibe o nome e os detalhes de armazenamento: `(Tamanho Real / Tamanho Virtual)`.
3. Clique no botão verde **`Montar`** ao lado do arquivo desejado para conectá-lo ao host.
4. O sistema criará a **LUN** correspondente em `/sys/kernel/config/usb_gadget/pendrive` e acionará o driver `dummy_udc.0`.
5. O sistema operacional reconhecerá a imagem como um dispositivo USB real recém-conectado.

---

### 3.3. Gerenciamento e Desmontagem

* **Desmontar uma unidade específica:** Clique no botão vermelho **`Desmontar`** ao lado do item montado. O gadget será reconfigurado mantendo as outras unidades ativas.
* **Atualizar lista:** Clique no botão **`Atualizar`** para reescanear a pasta em busca de novos arquivos e sincronizar o estado com o kernel.
* **Desmontar tudo:** Clique no botão **`Desmontar Tudo`** para desconectar todas as unidades ativas de uma só vez e limpar o gadget USB.

---

## 4. Arquitetura e Funcionamento Interno

### 4.1. Concorrência e Arquitetura Reativa (Iced)

* A interface utiliza o padrão **The Elm Architecture (TEA)** gerenciado pelo framework **Iced** em modo escuro nativo (`Theme::Dark`).
* Operações de I/O, diálogos de arquivos (`rfd::AsyncFileDialog`) e execuções com `pkexec` rodam de forma não-bloqueante via **`iced::Task`**, mantendo a interface fluida e responsiva durante qualquer processo.

### 4.2. Estrutura do Gadget USB (ConfigFS)

A aplicação manipula o subsistema USB Gadget com os seguintes descritores:

* **Vendor ID (idVendor):** `0x1d6b` (Linux Foundation)
* **Product ID (idProduct):** `0x0104` (Multifunction Composite Gadget)
* **Product String:** `Virtual Multi-Drive`
* **Função:** `mass_storage.usb0` com LUNs dinâmicas (`lun.0`, `lun.1`, ...), com flag `removable = 1`.

---

## 5. Diagnóstico de Problemas (Troubleshooting)

| Sintoma / Erro | Possível Causa | Solução |
| --- | --- | --- |
| **"Falha ao invocar pkexec"** | O serviço Polkit ou um agente gráfico de autenticação não está em execução. | Inicie um agente de autenticação (ex: `polkit-gnome` ou `lxpolkit`). |
| **"modprobe: FATAL: Module dummy_hcd not found"** | O módulo de emulação USB não está presente no kernel da sua distro. | Instale o pacote de módulos extras do kernel ou habilite `CONFIG_USB_DUMMY_HCD=m`. |
| **Tamanhos exibidos como `(- / -)`** | O utilitário `qemu-img` não está instalado no sistema. | Instale o pacote `qemu-utils` (Debian/Ubuntu) ou `qemu-img` (Arch/Fedora). |
| **Imagem não monta no explorador de arquivos** | O arquivo `.img` não possui partição ou sistema de arquivos reconhecido. | Utilize o criador integrado para gerar a imagem em EXT4 ou formate-a manualmente. |