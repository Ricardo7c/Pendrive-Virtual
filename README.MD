# 📖 Pendrive Virtual

## 1. Visão Geral

O **Pendrive Virtual** é uma aplicação para Linux desenvolvida em **Rust** (com interface em **eframe / egui**) que cria e emula unidades USB de armazenamento em massa (*Mass Storage Gadget*) diretamente em nível de kernel via **ConfigFS** e **dummy_hcd**.

O sistema permite:

* Criar imagens de disco formatadas em **EXT4** pré-alocadas de diferentes tamanhos (de 512 MB a 64 GB).
* Conectar múltiplas imagens ao mesmo tempo como unidades independentes (**Multi-LUN / Multi-Drive**).
* Montar, sincronizar e desmontar dinamicamente as unidades em tempo de execução sem travamento da interface.

---

## 2. Requisitos e Dependências do Sistema

### Módulos do Kernel Linux

* `dummy_hcd` (emulador de controladora USB Host/Device)
* `libcomposite` e `configfs` (configuração dinâmica de USB Gadgets)

### Utilitários do Sistema

* `pkexec` (Polkit) para elevação pontual de privilégios de administrador.
* `fallocate` (alocação rápida de espaço em disco).
* `mkfs.ext4` (formatação de sistema de arquivos EXT4).

---

## 3. Manual de Utilização da Interface

### 3.1. Criando um Novo Pendrive Virtual

1. No bloco superior **"Criar novo Pendrive"**, selecione o tamanho desejado no menu suspenso (*512M, 1G, 2G, 4G, 8G, 16G, 32G ou 64G*).
2. Clique no botão **`💾 Criar`**.
3. Na janela de diálogo que se abrir, escolha o diretório de destino e confirme o nome do arquivo (`.img`).
4. Quando solicitado pelo sistema, insira sua senha de administrador (Polkit).
5. O arquivo será criado via `fallocate` e formatado em `EXT4` automaticamente.

---

### 3.2. Conectando / Montando Imagens de Disco

1. Clique no botão **`➕ Adicionar Imagem`**.
2. Selecione qualquer arquivo de imagem compatível (`.img`, `.iso`, `.bin`).
3. O software configurará uma nova **LUN** em `/sys/kernel/config/usb_gadget/pendrive` e acionará o driver `dummy_udc.0`.
4. O sistema operacional reconhecerá a imagem como um pendrive USB real recém-plugado.

---

### 3.3. Gerenciamento e Desmontagem

* **Desmontar uma unidade específica:** Na lista de **Unidades Ativas**, clique no botão **`❌`** ao lado do dispositivo desejado. O sistema reindexará as LUNs restantes automaticamente.
* **Desmontar tudo:** Clique no botão **`⏏ Desmontar Tudo`** para desconectar todas as unidades e limpar o gadget USB no kernel.

---

## 4. Arquitetura e Funcionamento Interno

### 4.1. Concorrência e Interface Responsiva

* A GUI usa canais **MPSC assíncronos** (`crossbeam-channel`) para delegar a execução de comandos `pkexec` a threads secundárias (`thread::spawn`), garantindo que a tela nunca congele durante formatações ou operações do kernel.

### 4.2. Estrutura do Gadget USB (ConfigFS)

A aplicação manipula o subsistema USB Gadget com os seguintes descritores padrão:

* **Vendor ID (idVendor):** `0x1d6b` (Linux Foundation)
* **Product ID (idProduct):** `0x0104` (Multifunction Composite Gadget)
* **Product String:** `Virtual Multi-Drive`
* **Função:** `mass_storage.usb0` com LUNs numeradas (`lun.0`, `lun.1`, ...), com flag `removable = 1`.

---

## 5. Diagnóstico de Problemas (Troubleshooting)

| Sintoma / Erro | Possível Causa | Solução |
| --- | --- | --- |
| **"Falha ao invocar pkexec"** | O serviço Polkit ou um agente gráfico de autenticação não está em execução. | Inicie um agente de autenticação (ex: `polkit-gnome` ou `lxpolkit`). |
| **"modprobe: FATAL: Module dummy_hcd not found"** | O módulo de emulação USB não está compilado na sua distribuição. | Instale o pacote de módulos extras do kernel ou ative `CONFIG_USB_DUMMY_HCD=m`. |
| **Imagem não monta no explorador de arquivos** | O arquivo `.img` não possui partição ou sistema de arquivos reconhecido. | Utilize a ferramenta integrada para criar a imagem formatada em EXT4 ou formate-a manualmente. |